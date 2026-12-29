//! Optional projections from LSP values into hostless `EditorView` models.
use crate::DiagnosticStore;
use fret_editor::{
    CompletionItem, CompletionKind, CompletionSession, EditorView, InlayHint, InlayHintKind,
    InlayVisual, SignatureHelp,
};
use fret_editor_core::Rgba8;
use ls_types::{
    CompletionItem as LspCompletionItem, Documentation, InlayHint as LspInlayHint, InlayHintLabel,
    SignatureHelp as LspSignatureHelp,
};
use std::sync::Arc;

/// Applies canonical diagnostics and overview markers to a view.
pub fn apply_diagnostics(view: &mut EditorView, store: &DiagnosticStore) {
    let decorations = store.to_decorations(view.rope(), |severity| {
        use fret_editor::DiagnosticSeverity as S;
        let color = match crate::diagnostics::editor_severity(severity) {
            S::Warning => [226, 160, 55, 255],
            S::Info => [68, 141, 232, 255],
            S::Hint => [137, 145, 158, 255],
            _ => [220, 80, 80, 255],
        };
        fret_editor::Decoration::wavy_underline(Rgba8::new(color)).paint
    });
    view.set_diagnostics(decorations, store.to_editor_overview_markers(view.rope()));
}
fn documentation(value: Option<&Documentation>) -> String {
    match value {
        Some(Documentation::String(value)) => value.clone(),
        Some(Documentation::MarkupContent(value)) => value.value.clone(),
        None => String::new(),
    }
}
fn completion_kind(kind: Option<ls_types::CompletionItemKind>) -> CompletionKind {
    if kind.is_some_and(|k| k == ls_types::CompletionItemKind::FUNCTION) {
        CompletionKind::Function
    } else if kind.is_some_and(|k| k == ls_types::CompletionItemKind::METHOD) {
        CompletionKind::Method
    } else if kind.is_some_and(|k| {
        k == ls_types::CompletionItemKind::FIELD || k == ls_types::CompletionItemKind::PROPERTY
    }) {
        CompletionKind::Field
    } else if kind.is_some_and(|k| k == ls_types::CompletionItemKind::VARIABLE) {
        CompletionKind::Variable
    } else if kind.is_some_and(|k| {
        k == ls_types::CompletionItemKind::CLASS
            || k == ls_types::CompletionItemKind::TYPE_PARAMETER
    }) {
        CompletionKind::Type
    } else if kind.is_some_and(|k| k == ls_types::CompletionItemKind::KEYWORD) {
        CompletionKind::Keyword
    } else if kind.is_some_and(|k| k == ls_types::CompletionItemKind::MODULE) {
        CompletionKind::Module
    } else {
        CompletionKind::Text
    }
}
fn completion_item(
    item: LspCompletionItem,
    ranges: &mut impl Iterator<Item = std::ops::Range<usize>>,
) -> CompletionItem {
    let mut next = || {
        ranges
            .next()
            .expect("validated completion edit in wire order")
    };
    let mut result = CompletionItem::new(item.label, completion_kind(item.kind));
    let insert = match item.text_edit {
        Some(ls_types::CompletionTextEdit::Edit(e)) => {
            result.edit_range = Some(next());
            Some(e.new_text)
        }
        Some(ls_types::CompletionTextEdit::InsertAndReplace(e)) => {
            result.edit_range = Some(next());
            result.replace_range = Some(next());
            Some(e.new_text)
        }
        None => item.insert_text.filter(|s| !s.is_empty()),
    };
    result.additional_edits = item
        .additional_text_edits
        .into_iter()
        .flatten()
        .map(|e| (next(), e.new_text))
        .collect();
    if item.insert_text_format == Some(ls_types::InsertTextFormat::SNIPPET) {
        result.kind = CompletionKind::Snippet;
        result.snippet_template = Some(insert.unwrap_or_else(|| result.label.clone()));
    } else if let Some(text) = insert {
        result.insert_text = text;
        result.explicit_insert = true;
    }
    result.detail = item.detail.unwrap_or_default();
    result.documentation = match item.documentation {
        Some(Documentation::String(text)) => text,
        Some(Documentation::MarkupContent(markup)) => markup.value,
        None => String::new(),
    };
    result.filter_text = item.filter_text.unwrap_or_default();
    result
}
/// Build a menu only for the exact snapshot that validated the response.
#[must_use]
pub fn completion_session(
    view: &EditorView,
    batch: crate::CompletionBatch,
    query: &str,
) -> Option<CompletionSession> {
    let binding = fret_editor::CompletionBinding::new(
        batch.store,
        batch.key,
        batch.revision,
        batch.rope_id,
        batch.request_byte,
        batch.authority,
    );
    if !binding.matches(view) {
        return None;
    }
    let mut ranges = batch.ranges.into_iter();
    Some(
        CompletionSession::new(
            batch
                .items
                .into_iter()
                .map(|item| completion_item(item, &mut ranges))
                .collect(),
            query,
        )
        .for_snapshot(binding),
    )
}
/// Starts a completion menu on the view. Returns false for a stale response.
pub fn apply_completions(
    view: &mut EditorView,
    batch: crate::CompletionBatch,
    query: &str,
) -> bool {
    let Some(session) = completion_session(view, batch, query) else {
        return false;
    };
    view.start_completion(session);
    true
}
/// Converts LSP signature help to the editor's hostless model.
#[must_use]
pub fn signature_help(help: &LspSignatureHelp) -> SignatureHelp {
    let index = help.active_signature.unwrap_or(0) as usize;
    let mut result = SignatureHelp::default();
    let Some(s) = help
        .signatures
        .get(index)
        .or_else(|| help.signatures.first())
    else {
        return result;
    };
    result.label = s.label.clone();
    let parameter = s
        .parameters
        .as_ref()
        .and_then(|p| p.get(s.active_parameter.or(help.active_parameter).unwrap_or(0) as usize));
    result.documentation = documentation(
        parameter
            .and_then(|p| p.documentation.as_ref())
            .or(s.documentation.as_ref()),
    );
    result.active_parameter = parameter.and_then(|p| match &p.label {
        ls_types::ParameterLabel::Simple(label) => s.label.find(label).map(|b| b..b + label.len()),
        ls_types::ParameterLabel::LabelOffsets([a, b]) => {
            let r = fret_editor::Rope::from_text(&s.label);
            (a <= b)
                .then_some(r.utf16_to_byte(*a as usize).ok()?..r.utf16_to_byte(*b as usize).ok()?)
        }
    });
    result
}
/// Converts an LSP inlay hint to an editor hint.
#[must_use]
pub fn inlay_hint(view: &EditorView, hint: &LspInlayHint) -> InlayHint {
    make_hint(
        crate::lsp_position_to_byte(view.rope(), hint.position),
        hint,
    )
}
fn make_hint(anchor: usize, hint: &LspInlayHint) -> InlayHint {
    let label = match &hint.label {
        InlayHintLabel::String(value) => value.clone(),
        InlayHintLabel::LabelParts(parts) => parts.iter().map(|part| part.value.as_str()).collect(),
    };
    let mut visual = InlayVisual::default();
    visual.label = Arc::from(label);
    let mut item = InlayHint::new(
        anchor,
        if hint.kind == Some(ls_types::InlayHintKind::PARAMETER) {
            InlayHintKind::Parameter
        } else {
            InlayHintKind::Type
        },
        visual,
    );
    item.themed = true;
    item
}
/// Apply hints using the byte anchors already rebased by the client.
pub fn apply_inlay_hints(view: &mut EditorView, hints: &[crate::InlayHintEntry]) {
    view.set_inlay_hints(
        hints
            .iter()
            .map(|h| make_hint(h.anchor(), h.hint()))
            .collect(),
    );
}
/// Convert hover text, keeping Markdown content for the host renderer.
pub fn hover_card(h: &ls_types::Hover) -> fret_editor::HoverCard {
    use ls_types::{HoverContents, MarkedString};
    let show = |m: &MarkedString| match m {
        MarkedString::String(s) => s.clone(),
        MarkedString::LanguageString(l) => l.value.clone(),
    };
    let text = match &h.contents {
        HoverContents::Scalar(m) => show(m),
        HoverContents::Markup(m) => m.value.clone(),
        HoverContents::Array(a) => a.iter().map(show).collect::<Vec<_>>().join("\n"),
    };
    let mut card = fret_editor::HoverCard::default();
    let (title, detail) = text.split_once('\n').unwrap_or((&text, ""));
    card.title = title.strip_suffix('\r').unwrap_or(title).into();
    card.documentation = detail.into();
    card
}
/// Bind a code action to a caller-owned command ID.
pub fn quick_fix(action: &ls_types::CodeAction, id: u64) -> fret_editor::QuickFix {
    let mut fix = fret_editor::QuickFix::default();
    fix.title = action.title.clone();
    fix.command = id;
    fix
}
/// Build inclusive sticky scope intervals from nested declarations.
pub fn scope_headers(
    rope: &fret_editor::Rope,
    symbols: &[crate::DocumentSymbolEntry],
) -> fret_editor::ScopeHeaderIndex {
    use fret_editor::{ScopeHeader, ScopeHeaderIndex, ScopeHeaderKind as K};
    use ls_types::SymbolKind as S;
    ScopeHeaderIndex::from_headers(
        rope.id(),
        symbols.iter().map(|s| {
            let kind = match s.kind {
                Some(S::FUNCTION | S::METHOD) => K::Function,
                Some(S::CLASS | S::STRUCT | S::INTERFACE | S::ENUM) => K::Type,
                Some(S::NAMESPACE | S::MODULE) => K::Module,
                _ => K::Block,
            };
            ScopeHeader::new(
                rope.byte_to_line(s.range.start),
                rope.byte_to_line(s.range.end.saturating_sub(1).max(s.range.start)),
                kind,
            )
        }),
    )
}
use fret_editor::{
    BlockBand, BlockId, BlockOwnerId, BlockPlacement, EditorLayer, EditorLayerPass,
    EditorPaintContext, LayerHandle, LayerLabel, LayerPreparation, OverlayActionId, OverlayHitId,
    OverlayHitRegion, PreparedViewportSnapshot, TextLayoutCache,
};
use fret_render::Rect;
#[derive(Debug, Default)]
struct LensPublication {
    attachment: Option<fret_editor::EditorAttachment>,
    actions: Vec<(OverlayActionId, u64)>,
    entries: usize,
    bytes: usize,
}
type SharedPublication = std::rc::Rc<std::cell::RefCell<LensPublication>>;
/// Handle for resolving only actions from the current lens publication.
#[derive(Debug, Clone)]
pub struct CodeLensHandle {
    layer: LayerHandle,
    publication: SharedPublication,
}
impl CodeLensHandle {
    /// Registration for `EditorView::remove_layer`.
    pub fn layer(&self) -> LayerHandle {
        self.layer
    }
    /// Stable command key (base plus original index) for a live action.
    pub fn command(&self, action: OverlayActionId) -> Option<u64> {
        let p = self.publication.borrow();
        if !p.attachment.as_ref()?.is_current() {
            return None;
        }
        p.actions
            .iter()
            .find(|(id, _)| *id == action)
            .map(|(_, key)| *key)
    }
    /// Paragraph count and UTF-8 title bytes in the shared cache, excluding viewport slots.
    pub fn cache_usage(&self) -> (usize, usize) {
        let p = self.publication.borrow();
        (p.entries, p.bytes)
    }
}
#[derive(Debug)]
struct CachedLens {
    title: Arc<str>,
    label: LayerLabel,
    used: u64,
}
#[derive(Debug)]
struct VisibleLens {
    index: usize,
    action: OverlayActionId,
    slot: Rect,
    clip: Rect,
}
/// Resolved command titles with a bounded, shared-by-title paragraph cache.
#[derive(Debug)]
pub struct CodeLensLayer {
    owner: BlockOwnerId,
    titles: std::collections::BTreeMap<BlockId, Arc<str>>,
    cache: Vec<CachedLens>,
    // The active prefix is pinned for paint. Keep a bounded spare pool across scrolls.
    overflow: Vec<CachedLens>,
    overflow_active: usize,
    visible: Vec<VisibleLens>,
    publication: SharedPublication,
    generation: u64,
}
impl Drop for CodeLensLayer {
    fn drop(&mut self) {
        *self.publication.borrow_mut() = Default::default();
    }
}
impl CodeLensLayer {
    /// Maximum shared cache entries and maximum reusable overflow slots.
    pub const MAX_ENTRIES: usize = 64;
    /// Maximum display bytes per title.
    pub const MAX_TITLE_BYTES: usize = 1024;
    /// Aggregate paragraph text budget.
    pub const MAX_BYTES: usize = 32 * 1024;
    /// Install resolved lenses together. Refuse collisions before adding reservations.
    pub fn install(
        view: &mut EditorView,
        lenses: &[crate::CodeLensEntry],
        base: u64,
    ) -> Option<CodeLensHandle> {
        let owner = view.fresh_band_owner();
        let mut bands = vec![];
        let mut titles = std::collections::BTreeMap::new();
        for (i, l) in lenses.iter().enumerate() {
            if let Some(command) = &l.command {
                let title = command.title.trim();
                if title.is_empty() {
                    continue;
                }
                let id = BlockId::new(base.checked_add(i as u64)?);
                if view.block_band(id).is_some() {
                    return None;
                }
                bands.push(BlockBand::new(
                    id,
                    owner,
                    BlockPlacement::BeforeLine(view.rope().byte_to_line(l.range.start)),
                    20.,
                )?);
                titles.insert(
                    id,
                    Arc::from(&title[..title.floor_char_boundary(Self::MAX_TITLE_BYTES)]),
                );
            }
        }
        if bands.is_empty() || !view.replace_owner_bands(owner, bands) {
            return None;
        }
        let publication = SharedPublication::default();
        let layer = view.add_layer(Self {
            owner,
            titles,
            cache: vec![],
            overflow: vec![],
            overflow_active: 0,
            visible: vec![],
            publication: publication.clone(),
            generation: 0,
        });
        Some(CodeLensHandle { layer, publication })
    }
    fn label(&self, index: usize) -> &LayerLabel {
        if index < Self::MAX_ENTRIES {
            &self.cache[index].label
        } else {
            &self.overflow[index - Self::MAX_ENTRIES].label
        }
    }
    fn prepare_label(
        &mut self,
        id: BlockId,
        cache: &mut TextLayoutCache,
        scale: f32,
    ) -> Option<usize> {
        let title = self.titles.get(&id)?;
        let index = if let Some(index) = self.cache.iter().position(|p| &p.title == title) {
            index
        } else {
            // Test feasibility before evicting entries that later rows can reuse.
            let (pinned, pinned_bytes) = self
                .cache
                .iter()
                .filter(|p| p.used == self.generation)
                .fold((0, 0), |(n, bytes), p| (n + 1, bytes + p.title.len()));
            if pinned == Self::MAX_ENTRIES || pinned_bytes + title.len() > Self::MAX_BYTES {
                let slot = self.overflow_active;
                self.overflow_active += 1;
                if slot == self.overflow.len() {
                    self.overflow.push(CachedLens {
                        title: title.clone(),
                        label: LayerLabel::new(title.as_ref()),
                        used: self.generation,
                    });
                } else if let Some(offset) = self.overflow[slot..]
                    .iter()
                    .take(Self::MAX_ENTRIES)
                    .position(|p| &p.title == title)
                {
                    self.overflow.swap(slot, slot + offset);
                } else {
                    let entry = &mut self.overflow[slot];
                    entry.title = title.clone();
                    entry.label.set_text(title);
                }
                self.overflow[slot].label.prepare(cache, scale, 12., false);
                return Some(Self::MAX_ENTRIES + slot);
            }
            let mut bytes = self.cache.iter().map(|p| p.title.len()).sum::<usize>();
            while self.cache.len() >= Self::MAX_ENTRIES || bytes + title.len() > Self::MAX_BYTES {
                let (index, old) = self
                    .cache
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.used != self.generation)
                    .min_by_key(|(_, p)| p.used)
                    .expect("an unpinned cache entry can be evicted");
                bytes -= old.title.len();
                let last = self.cache.len() - 1;
                self.cache.swap_remove(index);
                for row in &mut self.visible {
                    if row.index == last {
                        row.index = index;
                    }
                }
            }
            self.cache.push(CachedLens {
                title: title.clone(),
                label: LayerLabel::new(title.as_ref()),
                used: self.generation,
            });
            self.cache.len() - 1
        };
        let p = &mut self.cache[index];
        p.used = self.generation;
        p.label.prepare(cache, scale, 12., false);
        Some(index)
    }
}
impl EditorLayer for CodeLensLayer {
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
        self.visible.clear();
        self.overflow_active = 0;
        self.generation += 1;
        self.publication.borrow_mut().actions.clear();
        let f = frame.snapshot();
        for b in f.bands() {
            if b.band().owner() != self.owner {
                continue;
            }
            let Some(clip) = f.interactive_band_rect(b) else {
                continue;
            };
            let id = b.band().id();
            let Some(index) = self.prepare_label(id, cache, frame.scale()) else {
                continue;
            };
            let r = b.rect();
            let slot = Rect::new(
                r.x + 10.,
                r.y,
                self.label(index).width().ceil() + 4.,
                r.height,
            );
            let Some(clip) = slot.intersection(clip) else {
                continue;
            };
            let action = fret_editor::fresh_publication_action(id.get());
            self.visible.push(VisibleLens {
                index,
                action,
                slot,
                clip,
            });
            self.publication
                .borrow_mut()
                .actions
                .push((action, id.get()));
        }
        let mut p = self.publication.borrow_mut();
        // Never drop a visible row, even on unusually tall viewports. At most
        // MAX_ENTRIES slots survive when the overflow leaves the viewport.
        self.overflow
            .truncate(self.overflow_active.max(Self::MAX_ENTRIES));
        p.attachment = Some(frame.attachment());
        p.entries = self.cache.len();
        p.bytes = self.cache.iter().map(|p| p.title.len()).sum();
    }
    fn hit_regions(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        for row in &self.visible {
            out.push(OverlayHitRegion::new(
                OverlayHitId::new(row.action.get()),
                row.clip,
                row.action,
                0,
            ));
        }
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        for row in &self.visible {
            ctx.with_clip(row.clip, 0., |ctx| {
                self.label(row.index)
                    .paint(ctx, row.slot, f.theme().line_number_active)
            });
        }
    }
}
