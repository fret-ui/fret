use super::*;
use doc::{ChangeSet, DocSlice, Rope, TextEdit};
use fret_core::text::TextInputTarget;
use fret_editor::{
    EditorStore, EditorView, EditorViewConfig, FretGrammar, HostSettlementDecision as Decision,
    RustGrammar, SelectionRange, SelectionSet, SettlementMode, SharedEditorStore, StepBudget,
    SyntaxProvider, TransactionOutcome as Outcome,
};
use std::{cell::RefCell, rc::Rc};

/// Supplies syntax highlighters for mounted code surfaces by language tag.
pub trait CodeSyntaxFactory {
    /// Build a provider for a block's original language tag, such as `rust` or `fret`.
    fn syntax_provider(&self, language: &str) -> Box<dyn SyntaxProvider>;
}

/// Built-in Rust and Fret lexers with an unstyled fallback.
#[derive(Debug, Default, Clone, Copy)]
pub struct BuiltinCodeSyntaxFactory;
impl CodeSyntaxFactory for BuiltinCodeSyntaxFactory {
    fn syntax_provider(&self, language: &str) -> Box<dyn SyntaxProvider> {
        if language.eq_ignore_ascii_case("rust") || language.eq_ignore_ascii_case("rs") {
            Box::new(RustGrammar)
        } else if language.eq_ignore_ascii_case("fret") {
            Box::new(FretGrammar)
        } else {
            Box::new(Unstyled)
        }
    }
}
#[derive(Debug)]
struct Unstyled;
impl SyntaxProvider for Unstyled {
    fn id(&self) -> &'static str {
        "plaintext"
    }
    fn name(&self) -> &'static str {
        "Plain Text"
    }
    fn line_comment(&self) -> Option<&'static str> {
        None
    }
    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        None
    }
    fn bracket_pairs(&self) -> &'static [(char, char)] {
        &[]
    }
    fn tokenize_line(
        &self,
        _: &str,
        state: u64,
        _: &mut dyn FnMut(fret_editor::HighlightSpan),
    ) -> u64 {
        state
    }
}

/// Result of asking for an interactive source surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromotionOutcome {
    /// Live surface and current lease.
    Mounted(u64),
    /// No evictable surface. Keep displaying the preview.
    DeferredPromotion,
    /// The requested block is missing or has another kind.
    NotCode,
}
#[derive(Default)]
pub(super) struct Pool {
    pub slots: Vec<Slot>,
    cursor: usize,
    pub composing: Option<Id>,
    #[cfg(test)]
    on_proposal: Option<fn(&Pool)>,
}
pub(super) struct Slot {
    pub id: Id,
    pub view: Box<EditorView>,
    store: SharedEditorStore,
    lease: u64,
    used: u64,
    pub visible: bool,
    stamp: u64,
    language: doc::SmolStr,
    refresh_syntax: bool,
    focused: bool,
}
pub(super) struct CodeWindow {
    key: (u64, Range<usize>, usize),
    ime: fret_editor::WindowedImeSnapshot,
    pub texts: Vec<String>,
    base: usize,
}
impl CodeWindow {
    pub fn units(&self, at: usize) -> Option<usize> {
        let byte = self.ime.display_to_window_byte(at)?;
        Some(self.base + self.ime.window_text()[..byte].encode_utf16().count())
    }
    pub fn display_byte(&self, units: usize) -> Option<usize> {
        let at = ime::byte(self.ime.window_text(), units.checked_sub(self.base)?)?;
        self.ime.window_to_display_byte(at)
    }
}

fn prepare_viewport(
    view: &mut EditorView,
    content: Rect,
    bounds: Rect,
    cache: &mut TextLayoutCache,
) {
    let top = bounds.y.max(content.y);
    let bottom = (content.y + content.height).min(bounds.y + bounds.height);
    let viewport = Rect::new(content.x, top, content.width, (bottom - top).max(1.));
    view.set_bounds(viewport);
    let scroll = f64::from(top - content.y);
    if view.scroll_offset().1 != scroll {
        view.set_scroll(0., scroll)
    }
    view.prepare_frame(viewport, cache);
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.view.retire_surface();
        let mut store = self.store.borrow_mut();
        store.close_view(self.view.view_key());
        store.close_document(self.view.document_key());
    }
}
impl Slot {
    fn new(
        n: &doc::BlockNode,
        c: &RichEditorConfig,
        t: &RichEditorTheme,
        private: bool,
        factory: &dyn CodeSyntaxFactory,
    ) -> Self {
        let Kind::CodeBlock { language } = n.kind() else {
            unreachable!()
        };
        let mut store = EditorStore::new();
        let doc = store.open_rope(n.code().unwrap().clone(), SettlementMode::HostSettled);
        let key = store.open_view(doc).unwrap();
        let store = Rc::new(RefCell::new(store));
        let config = EditorViewConfig::default().with(|v| {
            v.deferred_syntax = true;
            v.show_minimap = false;
            v.highlight_active_line = false;
            v.caret_width = 0.;
            v.show_gutter = false;
            v.word_wrap = true;
            v.font_size = c.code_size;
            v.font_family.clone_from(&c.monospace);
            v.scale_factor = c.scale_factor;
            v.text_scale = c.text_scale;
            v.line_height_multiplier = c.line_height;
            v.code_padding_left = 0.;
            v.code_padding_right = 0.;
            v.projection = c.projection;
        });
        let mut view = Box::new(
            EditorView::attach(
                store.clone(),
                key,
                config,
                t.embedded(),
                factory.syntax_provider(language),
            )
            .unwrap(),
        );
        view.set_protected(private);
        view.set_focused(false, 0);
        Self {
            id: n.id(),
            view,
            store,
            lease: unique(),
            used: unique(),
            visible: false,
            stamp: n.content_stamp(),
            language: language.as_str().into(),
            refresh_syntax: false,
            focused: false,
        }
    }
    fn refresh_provider(&mut self, factory: &dyn CodeSyntaxFactory) {
        self.refresh_syntax = self.view.has_pending_host_proposals();
        if !self.refresh_syntax {
            self.view
                .set_grammar(factory.syntax_provider(&self.language));
        }
    }
    pub(super) fn set_focus(&mut self, focus: bool) {
        if focus != self.focused {
            self.focused = focus;
            self.view.set_focused(focus, 0);
        }
    }
    pub(super) fn project_mark(
        &mut self,
        state: &DocState,
        mark: &ime::ProvisionalComposition,
    ) -> Result<(), DocError> {
        let n = state.block_by_id(self.id)?;
        let pre = mark.overlay(state, n).map(|(range, text)| {
            let [a, b] = if self.id == mark.committed_target[0].block() {
                mark.cursor
            } else {
                [0; 2]
            };
            fret_editor::ActivePreedit::new(range.start, text, a.min(b)..a.max(b))
                .with_reversed_selection(a > b)
                .with_replace_range(range)
        });
        self.view
            .ime_set_preedit(pre)
            .map_err(|_| DocError::StalePatch)
    }
    fn synchronize(&mut self, target: &Rope, change: Option<(&doc::Commit, bool)>) -> Option<()> {
        if self.view.rope() == target {
            return Some(());
        }
        let (commit, undo) = change?;
        let d = commit.text_changes(self.id)?;
        let clean =
            authoritative_changes(self.view.rope(), target, if undo { d.invert() } else { d })?;
        let key = self.view.document_key();
        let rev = self.view.revision().checked_add(1)?;
        {
            let mut store = self.store.try_borrow_mut().ok()?;
            store.sync_host_authoritative(key, clean, rev).ok()?;
            if store.document(key)?.rope() != target {
                return None;
            }
        }
        self.view.synchronize();
        (self.view.rope() == target).then_some(())
    }
    fn cancel(&mut self) {
        self.view.cancel_pending_host_proposals()
    }
}
// Widen only into unchanged islands. If a seam reaches the next edit,
// merge first so both coordinate systems retain identical outer margins.
fn authoritative_changes(old: &Rope, target: &Rope, d: doc::ChangeDesc) -> Option<ChangeSet> {
    if d.length() != old.len_bytes() || d.new_length() != target.len_bytes() {
        return None;
    }
    let mut edits = d.iter_changed_ranges().peekable();
    let mut replacements: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    while let Some(e) = edits.next() {
        let mut a = e.old_from..e.old_to;
        let mut b = e.new_from..e.new_to;
        loop {
            let left = (a.start - old.snap_grapheme_floor(a.start))
                .max(b.start - target.snap_grapheme_floor(b.start));
            if replacements
                .last()
                .is_some_and(|(r, _)| a.start - r.end <= left)
            {
                let (r, s) = replacements.pop()?;
                a.start = r.start;
                b.start = s.start;
                break;
            }
            if left == 0 {
                break;
            }
            a.start = a.start.checked_sub(left)?;
            b.start = b.start.checked_sub(left)?;
        }
        loop {
            let right = (old.snap_grapheme_ceil(a.end) - a.end)
                .max(target.snap_grapheme_ceil(b.end) - b.end);
            if let Some(next) = edits.next_if(|next| next.old_from - a.end <= right) {
                a.end = next.old_to;
                b.end = next.new_to;
            } else if right == 0 {
                break;
            } else {
                a.end += right;
                b.end += right;
            }
        }
        replacements.push((a, b));
    }
    let replacements = replacements
        .into_iter()
        .map(|(a, b)| Some((a, target.slice(b).ok()?.to_string())))
        .collect::<Option<Vec<_>>>()?;
    ChangeSet::from_edits(
        old.len_bytes(),
        replacements
            .iter()
            .map(|(a, text)| TextEdit::replace(a.start, a.end, text)),
    )
    .ok()
}
fn local_selection(
    id: Id,
    [a, b]: [Point; 2],
    nav: RichFlowNavigator,
    x: f32,
) -> Option<SelectionRange> {
    (id == b.block()).then(|| {
        SelectionRange::new(
            if a.block() == id {
                a.offset()
            } else {
                b.offset()
            },
            b.offset(),
        )
        .with_affinity(visual(nav.affinity))
        .with_goal_x(nav.preferred_x.map(|v| v - x))
    })
}
pub(super) fn visual(a: Affinity) -> doc::VisualAffinity {
    match a {
        Affinity::Upstream => doc::VisualAffinity::Upstream,
        Affinity::Downstream => doc::VisualAffinity::Downstream,
    }
}
impl Pool {
    fn victim(&self, focus: Option<Id>, explicit: bool) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                Some(s.id) != focus
                    && Some(s.id) != self.composing
                    && !s.view.has_pending_host_proposals()
                    && !s.view.has_composition()
                    && (explicit || !s.visible)
            })
            .min_by_key(|(_, s)| (s.visible, s.used))
            .map(|(i, _)| i)
    }
    pub fn get(&self, id: Id) -> Option<&Slot> {
        self.slots.iter().find(|s| s.id == id)
    }
    pub fn pending(&self) -> bool {
        self.slots
            .iter()
            .any(|s| s.view.has_pending_host_proposals())
    }
}
impl RichEditorView {
    /// Replace the provider on each live editor without replacing its store or lease.
    /// Pending edits finish settlement before the next syntax pass.
    pub fn set_syntax_factory(&mut self, factory: impl CodeSyntaxFactory + 'static) {
        self.syntax_factory = Box::new(factory);
        for slot in &mut self.pool.slots {
            slot.refresh_provider(self.syntax_factory.as_ref());
        }
        self.paint_rev += 1;
    }
    /// Number of live code editors, including offscreen residents.
    pub fn mounted_code_slots(&self) -> usize {
        self.mounted_count()
    }
    /// Number of live stores. Each has one document and one view.
    pub fn mounted_count(&self) -> usize {
        self.pool.slots.len()
    }
    /// Inspect a live editor without borrowing its mutable store.
    pub fn mounted(&self, id: Id) -> Option<&EditorView> {
        self.pool.get(id).map(|s| s.view.as_ref())
    }
    /// Promote a read-only source preview if a lease is available.
    pub fn promote(&mut self, id: Id) -> PromotionOutcome {
        self.mount(id, true)
    }
    fn mount(&mut self, id: Id, explicit: bool) -> PromotionOutcome {
        let Some(n) = self
            .doc
            .state()
            .block_by_id(id)
            .ok()
            .filter(|n| n.code().is_some())
        else {
            return PromotionOutcome::NotCode;
        };
        if let Some(slot) = self.pool.slots.iter_mut().find(|s| s.id == id) {
            slot.used = unique();
            return PromotionOutcome::Mounted(slot.lease);
        }
        if self.pool.slots.len() >= self.config.code_pool_capacity {
            let focus = self
                .selection
                .filter(|_| self.focused)
                .map(|p| p[1].block());
            let Some(idx) = self.pool.victim(focus, explicit) else {
                return PromotionOutcome::DeferredPromotion;
            };
            self.pool.slots.swap_remove(idx);
        }
        let mut slot = Slot::new(
            n,
            &self.config,
            &self.theme,
            self.protected,
            self.syntax_factory.as_ref(),
        );
        if let Some(r) = self.selection.and_then(|s| {
            local_selection(
                id,
                s,
                self.nav,
                self.flow
                    .items
                    .iter()
                    .find(|i| i.id == id)
                    .map_or(0., |i| i.origin[0]),
            )
        }) {
            slot.view.set_selection(SelectionSet::single(r))
        }
        if let Some(mark) = self.ime.visible()
            && slot.project_mark(self.doc.state(), mark).is_err()
        {
            return PromotionOutcome::DeferredPromotion;
        }
        let lease = slot.lease;
        self.pool.slots.push(slot);
        PromotionOutcome::Mounted(lease)
    }
    pub(super) fn sync_code(&mut self, change: Option<(&doc::Commit, bool)>) {
        let state = self.doc.state();
        self.pool.slots.retain_mut(|slot| {
            let Ok(n) = state.block_by_id(slot.id) else {
                return false;
            };
            let Some(target) = n.code() else { return false };
            if n.content_stamp() != slot.stamp {
                if slot.synchronize(target, change).is_none() {
                    *slot = Slot::new(
                        n,
                        &self.config,
                        &self.theme,
                        self.protected,
                        self.syntax_factory.as_ref(),
                    )
                }
                if let Kind::CodeBlock { language } = n.kind()
                    && slot.language != language.as_str()
                {
                    slot.language = language.as_str().into();
                    slot.refresh_provider(self.syntax_factory.as_ref());
                }
                slot.stamp = n.content_stamp()
            }
            if let Some(r) = self.selection.and_then(|s| {
                local_selection(
                    slot.id,
                    s,
                    self.nav,
                    self.flow
                        .items
                        .iter()
                        .find(|i| i.id == slot.id)
                        .map_or(0., |i| i.origin[0]),
                )
            }) && slot.view.selection().primary() != r
            {
                slot.view.set_selection(SelectionSet::single(r))
            }
            true
        });
    }
    pub(super) fn uses_code(&self, id: Id) -> bool {
        self.pool.get(id).is_some()
    }
    pub(super) fn mount_visible(&mut self, id: Id) {
        if matches!(self.mount(id, false), PromotionOutcome::Mounted(_))
            && let Some(s) = self.pool.slots.iter_mut().find(|s| s.id == id)
        {
            s.visible = true;
        }
    }
    pub(super) fn measure_code(
        &mut self,
        id: Id,
        width: f32,
        y: f32,
        cache: &mut TextLayoutCache,
    ) -> f32 {
        let slot = self.pool.slots.iter_mut().find(|s| s.id == id).unwrap();
        let entry = self.shapes.entries.get_mut(&id).unwrap();
        let v = &mut slot.view;
        if entry.measured_lease == Some(slot.lease) {
            return (v.intrinsic_document_height() as f32).ceil().max(1.);
        }
        entry.measured_lease = Some(slot.lease);
        let bounds = self.flow.bounds;
        prepare_viewport(
            v,
            Rect::new(bounds.x, y, width, bounds.height + (bounds.y - y).max(0.)),
            bounds,
            cache,
        );
        (v.intrinsic_document_height() as f32).ceil().max(1.)
    }
    /// Whether any mounted code editor needs a further frame of background work.
    pub fn has_pending_syntax_work(&self) -> bool {
        self.pool
            .slots
            .iter()
            .any(|slot| slot.view.background_pending())
    }
    pub(super) fn prepare_code(&mut self, cache: &mut TextLayoutCache, step_syntax: bool) {
        let len = self.pool.slots.len();
        if len == 0 {
            return;
        }
        for slot in &mut self.pool.slots {
            if slot.refresh_syntax {
                slot.refresh_provider(self.syntax_factory.as_ref());
            }
        }
        let b = self.config.syntax_step_budget;
        let active = self
            .pool
            .slots
            .iter()
            .filter(|s| s.view.background_pending())
            .count();
        let shares = active.min(b.max_lines).min(b.max_bytes).min(b.max_steps);
        if step_syntax && let Some(shares) = std::num::NonZeroUsize::new(shares) {
            let budget = StepBudget::new(
                b.max_lines / shares,
                b.max_bytes / shares,
                b.max_steps / shares,
            );
            let mut done = 0;
            for _ in 0..len {
                let index = self.pool.cursor % len;
                self.pool.cursor = (index + 1) % len;
                let v = &mut self.pool.slots[index].view;
                if v.background_pending() {
                    let before = v.syntax_lines_scanned();
                    v.advance_background_work(budget);
                    self.flow.stats.syntax_lines += v.syntax_lines_scanned().saturating_sub(before);
                    done += 1;
                    if done == shares.get() {
                        break;
                    }
                }
            }
        }
        for slot in &mut self.pool.slots {
            let focus = self.focused && self.selection.is_some_and(|[_, b]| b.block() == slot.id);
            slot.set_focus(focus);
            if let Some(item) = self.flow.items.iter().find(|i| i.id == slot.id) {
                let e = self.shapes.entries.get_mut(&slot.id).unwrap();
                if !e.mounted() {
                    continue;
                }
                let r = Rect::new(
                    item.origin[0],
                    item.origin[1],
                    item.width,
                    (item.rect.height - layout::CODE_HEADER - layout::CODE_PADDING).max(1.),
                );
                prepare_viewport(&mut slot.view, r, self.flow.bounds, cache);
                if self.protected {
                    continue;
                }
                let key = slot.view.semantic_publication_key();
                if e.code_window.as_ref().is_none_or(|w| w.key != key) {
                    let ime = slot.view.prepared_ime_window();
                    let base = slot
                        .view
                        .rope()
                        .byte_to_utf16(ime.window_rope_bytes().start)
                        .unwrap();
                    let mut window = CodeWindow {
                        key,
                        ime,
                        base,
                        texts: Vec::new(),
                    };
                    e.semantic_gen = unique();
                    e.runs.clear();
                    let separate = !self.ime.visible().is_some_and(|m| {
                        m.committed_target[0].block() != m.committed_target[1].block()
                    });
                    slot.view
                        .visit_viewport_text_runs(separate, |mut run, text| {
                            run.set_layout(run.line(), run.bounds().translated([-r.x, -r.y]));
                            window.texts.push(text.into());
                            e.runs.push(run);
                        });
                    e.code_window = Some(window);
                }
            }
        }
    }
    /// Replace the selected source range under host admission. A missing revision
    /// vetoes the edit. A stale revision is rejected by the store itself.
    pub fn edit_code(
        &mut self,
        id: Id,
        lease: u64,
        text: &str,
        revision: Option<u64>,
    ) -> Result<(), DocError> {
        if self.is_composing() {
            return Err(DocError::StalePatch);
        }
        let [a, b] = self.selection.ok_or(DocError::InvalidBoundary)?;
        if a.block() != id || b.block() != id {
            return Err(DocError::InvalidBoundary);
        }
        let old = self.doc.snapshot();
        let c = self.settle_source([a, b], lease, text, revision, None)?;
        self.after_change(&old, &c, false);
        Ok(())
    }
    pub(super) fn settle_source(
        &mut self,
        [a, b]: [Point; 2],
        lease: u64,
        text: &str,
        revision: Option<u64>,
        after: Option<[usize; 2]>,
    ) -> Result<doc::Commit, DocError> {
        let id = a.block();
        let base = self.doc.snapshot();
        let slot = self
            .pool
            .slots
            .iter_mut()
            .find(|s| s.id == id && s.lease == lease)
            .ok_or(DocError::StalePatch)?;
        let range = a.offset().min(b.offset())..a.offset().max(b.offset());
        if text.len() > slot.view.config().max_paste_expanded_bytes
            || slot
                .view
                .rope()
                .len_bytes()
                .saturating_sub(range.len())
                .saturating_add(text.len())
                > fret_editor::MAX_ROPE_BYTES
        {
            return Err(DocError::CapacityExhausted);
        }
        let normalized;
        let text = if text.contains(doc::OBJECT) {
            normalized = text.replace(doc::OBJECT, "�");
            normalized.as_str()
        } else {
            text
        };
        let prepared = self.doc.prepare_replace_selection_with_selection(
            DocSelection::Text(a, b),
            DocSlice::text(text),
            self.selection.map(|[a, b]| DocSelection::Text(a, b)),
            |c| input::replacement_selection(c, after),
        )?;
        if prepared.commit().mapping().steps().is_empty() {
            return Ok(prepared.publish());
        }
        // Submit an explicit range to the store. Installing a temporary view
        // selection would cancel the live composition before host admission.
        let changes = ChangeSet::from_edits(
            slot.view.rope().len_bytes(),
            [TextEdit::replace(range.start, range.end, text)],
        )
        .map_err(|_| DocError::InvalidBoundary)?;
        let origin = if slot.view.has_composition() {
            fret_editor::EditOrigin::ImeCommit
        } else {
            fret_editor::EditOrigin::UserInput
        };
        let tx =
            fret_editor::Transaction::new(changes, origin, 0).at_revision(slot.view.revision());
        let result = slot.store.borrow_mut().dispatch_transaction(
            slot.view.document_key(),
            Some(slot.view.view_key()),
            tx,
        );
        let Ok(Outcome::Proposed(p)) = result else {
            return Err(DocError::InvalidBoundary);
        };
        #[cfg(test)]
        let slot = {
            if let Some(pause) = self.pool.on_proposal.take() {
                pause(&self.pool)
            }
            self.pool.slots.iter_mut().find(|s| s.id == id).unwrap()
        };
        let proposal = p.proposal_id();
        let candidate = (|| {
            if revision.is_none()
                || slot.stamp != base.block_by_id(id)?.content_stamp()
                || p.doc() != slot.view.document_key()
                || p.source_view() != Some(slot.view.view_key())
                || p.base_revision() != slot.view.revision()
                || p.settlement().is_some()
                || base.block_by_id(id)?.code() != Some(slot.view.rope())
            {
                return Err(DocError::StalePatch);
            }
            let planned = prepared.commit();
            let mut rope = slot.view.rope().clone();
            rope.apply_change_set(p.changes())
                .map_err(|_| DocError::InvalidBoundary)?;
            if planned.state().block_by_id(id)?.code() != Some(&rope) {
                return Err(DocError::Schema);
            }
            Ok(())
        })();
        let decision = match (&candidate, revision) {
            (Ok(_), Some(revision)) => Decision::Applied {
                canonical: p.changes().clone(),
                revision,
            },
            _ => Decision::Rejected,
        };
        let settled = slot.view.settle_host_proposal(proposal, decision);
        if !matches!(
            settled,
            Ok(Outcome::Committed(_) | Outcome::CommittedWithFollowUpError { .. })
        ) {
            slot.cancel();
            return Err(candidate.err().unwrap_or(DocError::StalePatch));
        }
        Ok(prepared.publish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Plain;
    impl CodeSyntaxFactory for Plain {
        fn syntax_provider(&self, _: &str) -> Box<dyn SyntaxProvider> {
            Box::new(Unstyled)
        }
    }
    fn source(text: &str) -> (RichEditorView, Id) {
        let block = doc::Block::new(
            Kind::CodeBlock {
                language: "rust".into(),
            },
            text,
        );
        let doc = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![block],
        )
        .unwrap();
        let id = doc.state().editable_at(0).unwrap().id();
        let mut v = RichEditorView::new(doc, Default::default(), Default::default());
        v.promote(id);
        (v, id)
    }
    const BOUNDS: Rect = Rect::new(0., 0., 360., 120.);
    #[test]
    fn factory_change_waits_for_proposal_and_preserves_mark() {
        use fret_core::text::TextInputRequest;
        let (mut v, id) = source("before");
        let stamp = v.input_status().stamp();
        v.apply_input(TextInputRequest::SetMarkedText {
            expected_target: stamp.target,
            expected_content: stamp.content,
            expected_composition: stamp.composition,
            replace_range_utf16: None,
            text: "abc".into(),
            relative_selection_utf16: [3, 1],
            clauses: vec![],
        })
        .unwrap();
        let mut cache = TextLayoutCache::with_bundled_fonts();
        v.prepare_frame(BOUNDS, &mut cache);
        let slot = &v.pool.slots[0];
        let generation = slot.view.composition_generation();
        let changes = ChangeSet::from_edits(6, [TextEdit::replace(0, 0, "abc")]).unwrap();
        let tx = fret_editor::Transaction::new(changes, fret_editor::EditOrigin::ImeCommit, 0)
            .at_revision(slot.view.revision());
        let Outcome::Proposed(proposal) = slot
            .store
            .borrow_mut()
            .dispatch_transaction(slot.view.document_key(), Some(slot.view.view_key()), tx)
            .unwrap()
        else {
            panic!()
        };
        v.set_syntax_factory(Plain);
        v.reprepare_geometry(BOUNDS, &mut cache);
        assert!(v.has_pending_input() && v.is_composing());
        assert_eq!(v.mounted(id).unwrap().grammar().id(), "rust");
        v.pool.slots[0]
            .view
            .settle_host_proposal(proposal.proposal_id(), Decision::Rejected)
            .unwrap();
        v.prepare_frame(BOUNDS, &mut cache);
        let slot = v.mounted(id).unwrap();
        assert_eq!(slot.grammar().id(), "plaintext");
        assert!(!v.has_pending_input() && v.is_composing() && slot.has_composition());
        assert_eq!(slot.composition_generation(), generation);
        assert_eq!(slot.prepared_ime_window().window_text(), "abcbefore");
    }
    #[test]
    fn mounted_language_tracks_conversion_and_history() {
        let (mut v, id) = source("let a = 1;");
        let lease = v.promote(id);
        v.apply(Step::ConvertBlock(
            id,
            Kind::CodeBlock {
                language: "fret".into(),
            },
        ))
        .unwrap();
        for (i, tag) in ["fret", "rust", "fret"].into_iter().enumerate() {
            match i {
                1 => assert!(v.undo().unwrap()),
                2 => assert!(v.redo().unwrap()),
                _ => (),
            }
            assert_eq!(v.promote(id), lease);
            assert_eq!(
                v.state().block_by_id(id).unwrap().kind(),
                &Kind::CodeBlock {
                    language: tag.into()
                }
            );
            assert_eq!(v.mounted(id).unwrap().grammar().id(), tag);
        }
    }
    #[test]
    fn geometry_and_dpi_changes_do_not_advance_syntax() {
        let (mut v, id) = source(&"let value = 42;\n".repeat(10));
        v.config.syntax_step_budget = StepBudget::new(2, 65536, 262144);
        let mut cache = TextLayoutCache::with_bundled_fonts();
        assert_eq!(v.prepare_frame(BOUNDS, &mut cache).syntax_lines, 2);
        assert!(v.has_pending_syntax_work());
        let rev = v.paint_rev();
        v.set_scale_factor(2.);
        v.set_scale_factor(2.);
        assert_eq!(v.paint_rev(), rev + 1);
        assert_eq!(v.mounted(id).unwrap().config().scale_factor, 2.);
        for _ in 0..3 {
            assert_eq!(v.reprepare_geometry(BOUNDS, &mut cache).syntax_lines, 0);
            assert_eq!(v.mounted(id).unwrap().syntax_lines_scanned(), 2);
            assert!(v.has_pending_syntax_work());
        }
        v.set_scale_factor(f32::NAN);
        assert_eq!(v.mounted(id).unwrap().config().scale_factor, 1.);
        for _ in 0..10 {
            if !v.has_pending_syntax_work() {
                break;
            }
            assert!(v.prepare_frame(BOUNDS, &mut cache).syntax_lines <= 2);
        }
        assert!(!v.has_pending_syntax_work());
        assert!(v.mounted(id).unwrap().syntax_pass().is_some());
    }
    #[test]
    fn language_tags_and_live_factory_replacement() {
        for (tag, expected) in [
            ("rust", "rust"),
            ("RS", "rust"),
            ("FrEt", "fret"),
            ("", "plaintext"),
            ("other", "plaintext"),
        ] {
            let block = doc::Block::new(
                Kind::CodeBlock {
                    language: tag.into(),
                },
                "let value = 42;",
            );
            let doc = RichDocument::new(
                doc::DocumentId(std::num::NonZeroU64::MIN),
                Default::default(),
                vec![block],
            )
            .unwrap();
            let mut v = RichEditorView::new(doc, Default::default(), Default::default());
            let id = v.state().editable_at(0).unwrap().id();
            let lease = v.promote(id);
            let grammar = v.mounted(id).unwrap().grammar();
            assert_eq!(grammar.id(), expected);
            let mut spans = 0;
            let state = grammar.tokenize_line("let value = 42;", 0, &mut |_| spans += 1);
            assert_eq!(state, 0);
            assert_eq!(spans == 0, expected == "plaintext");
            let p = Point::new(id, 2);
            v.set_selection(p, p).unwrap();
            v.set_syntax_factory(Plain);
            assert_eq!(v.promote(id), lease);
            assert_eq!(v.mounted_code_slots(), 1);
            let view = v.mounted(id).unwrap();
            assert_eq!(view.selection().primary(), SelectionRange::new(2, 2));
            assert_eq!(
                view.grammar()
                    .tokenize_line("fn f() {}", 7, &mut |_| panic!()),
                7
            );
        }
    }
    #[test]
    fn live_proposal_is_pinned_even_without_focus() {
        for revision in [None, Some(0), Some(1)] {
            let code = doc::Block::new(
                Kind::CodeBlock {
                    language: "rs".into(),
                },
                "abc",
            );
            let d = RichDocument::new(
                doc::DocumentId(std::num::NonZeroU64::MIN),
                Default::default(),
                vec![code; 2],
            )
            .unwrap();
            let mut v = RichEditorView::new(
                d,
                RichEditorConfig::default().with(|c| c.code_pool_capacity = 1),
                Default::default(),
            );
            v.set_focused(false);
            let id = v.state().editable_at(0).unwrap().id();
            let other = v.state().editable_at(1).unwrap().id();
            let PromotionOutcome::Mounted(lease) = v.promote(id) else {
                panic!()
            };
            v.pool.on_proposal = Some(|pool| {
                assert!(pool.pending());
                assert_eq!(pool.slots.len(), 1);
                assert_eq!(pool.victim(None, true), None);
            });
            assert_eq!(
                v.edit_code(id, lease, "x", revision).is_ok(),
                revision == Some(1)
            );
            assert!(v.pool.on_proposal.is_none());
            assert!(!v.has_pending_input());
            assert!(matches!(v.promote(other), PromotionOutcome::Mounted(_)));
        }
    }
    #[test]
    fn late_store_veto_preserves_composition_generation() {
        use fret_core::text::target::TextInputRequest;
        let code = doc::Block::new(
            Kind::CodeBlock {
                language: "rs".into(),
            },
            "before",
        );
        let d = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![code],
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let p = v.selection().unwrap()[0];
        let PromotionOutcome::Mounted(lease) = v.promote(p.block()) else {
            panic!()
        };
        let s = v.input_status().stamp();
        v.apply_input(TextInputRequest::SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: None,
            text: "abc".into(),
            relative_selection_utf16: [3, 1],
            clauses: vec![],
        })
        .unwrap();
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 360., 120.);
        v.prepare_frame(bounds, &mut cache);
        let generation = v.mounted(p.block()).unwrap().composition_generation();
        let caret = v.query().caret_rect().unwrap();
        for revision in [None, Some(0)] {
            assert!(
                v.settle_source([p; 2], lease, "new", revision, None)
                    .is_err()
            );
            v.prepare_frame(bounds, &mut cache);
            let slot = v.mounted(p.block()).unwrap();
            assert!(v.is_composing() && slot.has_composition());
            assert_eq!(generation, slot.composition_generation());
            assert_eq!(v.query().caret_rect(), Some(caret));
            assert_eq!(slot.prepared_ime_window().window_text(), "abcbefore");
            assert!(!v.has_pending_input());
        }
    }
    #[test]
    fn repeated_text_preserves_the_actual_deletion_site() {
        let old = Rope::from_text("aaaa");
        let new = Rope::from_text("aaa");
        for at in 0..4 {
            let c = ChangeSet::from_edits(4, [TextEdit::replace(at, at + 1, "")]).unwrap();
            let deletion = authoritative_changes(&old, &new, c.desc().clone()).unwrap();
            let insertion = authoritative_changes(&new, &old, c.desc().invert()).unwrap();
            assert_eq!(deletion.edits().next().unwrap().from, at);
            assert_eq!(insertion.edits().next().unwrap().from, at);
        }
    }
}
