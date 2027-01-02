use crate::ide_overlays::SnippetSession;
use crate::*;
use fret_core::{
    NodeId, WakeDemand,
    text::{
        BeforeInputDecision, BeforeInputKind, BeforeInputPolicy, ParagraphMetricSpan,
        ShapedParagraph, TextLayoutCache, TextStyle,
    },
};
use fret_render::{DrawList, Rect};
use std::{
    cell::{Ref, RefCell},
    fmt,
    ops::Range,
    rc::Rc,
    sync::Arc,
};
#[path = "background.rs"]
mod background;
#[path = "bands.rs"]
mod bands;
#[path = "editing.rs"]
mod editing;
#[path = "ide.rs"]
mod ide;
#[path = "input.rs"]
mod input;
#[path = "layout.rs"]
mod layout;
#[path = "owner_marks.rs"]
mod owner_marks;
pub(crate) use owner_marks::OwnerOverview;
pub use owner_marks::SourceCoverage;
#[path = "paint.rs"]
mod paint;
#[path = "target.rs"]
mod target;
use background::Background;
use input::DragMode;
use layout::LayoutWork;
pub use layout::{PreeditUnderline, preedit_underlines};

/// Opaque registration returned by the view for later removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerHandle(u64);
/// Opaque registration returned by the view for later removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GutterColumnHandle(u64);
/// Opaque registration returned by the view for later removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OverviewContributorHandle(u64);
/// Exact submission result. A follow-up error is part of a successful publication.
pub type EditorCommitResult = Result<TransactionOutcome, TransactionError>;

/// Shared single-writer store. Views release the borrow before shaping or painting.
pub type SharedEditorStore = Rc<RefCell<EditorStore>>;
/// Weak lifetime and revision fence for extensions retaining deferred actions.
#[derive(Clone, Debug)]
pub struct EditorAttachment {
    life: std::rc::Weak<()>,
    target: Option<std::rc::Weak<()>>,
    store: std::rc::Weak<RefCell<EditorStore>>,
    key: ViewKey,
    doc: DocumentKey,
    revision: u64,
}
impl EditorAttachment {
    /// Store identity for rejecting same-numbered document keys in independent stores.
    pub fn store_id(&self) -> Option<StoreId> {
        self.store.upgrade()?.try_borrow().ok().map(|s| s.id())
    }
    /// Document revision captured by this attachment.
    pub const fn revision(&self) -> u64 {
        self.revision
    }
    /// The original view still exists and the live store has the same document revision.
    pub fn is_current(&self) -> bool {
        self.life.strong_count() != 0
            && self.target.as_ref().is_none_or(|t| t.strong_count() != 0)
            && self.store.upgrade().is_some_and(|s| {
                s.try_borrow().is_ok_and(|store| {
                    store
                        .view(self.key)
                        .is_some_and(|v| v.document() == self.doc)
                        && store
                            .document(self.doc)
                            .is_some_and(|d| d.revision() == self.revision)
                })
            })
    }
    /// Check registration ownership, even after an edit invalidates the comparison.
    pub fn owns(&self, view: &EditorView) -> bool {
        self.life.ptr_eq(&Rc::downgrade(&view.life))
    }
    /// Verify the exact view instance, including independent stores with identical key values.
    pub fn matches(&self, view: &EditorView) -> bool {
        self.owns(view) && view.revision == self.revision && self.is_current()
    }
}
enum Grammar {
    Owned(Arc<dyn SyntaxProvider>),
    Static(&'static dyn SyntaxProvider),
}
impl std::ops::Deref for Grammar {
    type Target = dyn SyntaxProvider;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Owned(provider) => provider.as_ref(),
            Self::Static(provider) => *provider,
        }
    }
}
/// A view owns presentation, transient interactions and one generation-checked view handle.
/// Document edits and undo history are shared through the kernel store.
pub struct EditorView {
    life: Rc<()>,
    target_life: Rc<()>,
    last_commit_result: Option<EditorCommitResult>,
    detached: bool,
    store_selection_gen: u64,
    pending_selection: Option<(u64, u64)>,
    tracked_proposals: Vec<ProposalId>,
    pending_cancel_proposals: Vec<ProposalId>,
    pending_cancel_composition: Option<CompositionGeneration>,
    pending_publish_folds: bool,
    isolate: bool,
    store: SharedEditorStore,
    key: ViewKey,
    doc: DocumentKey,
    doc_id: u64,
    rope: Rope,
    revision: u64,
    selection: SelectionSet,
    viewport: VirtualLineViewport,
    frame: PreparedViewportSnapshot,
    published_completion: std::cell::Cell<Option<layers::MenuPlacement>>,
    pointer: input::PointerState,
    blink: input::CaretBlink,
    input: target::InputSession,
    ide: ide::IdeState,
    work: LayoutWork,
    extensions: Extensions,
    background: Background,
    config: EditorViewConfig,
    theme: EditorTheme,
    grammar: Grammar,
    search: SearchSession,
    before_input_policy: BeforeInputPolicy,
    before_input_hook: Option<Arc<EditorBeforeInputFn>>,
    surface_bounds: Rect,
    scroll_x: f64,
    scroll_y: f64,
    mono_advance: f32,
    default_line_height: f32,
    node: Option<NodeId>,
    needs_layout: bool,
}
impl fmt::Debug for EditorView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorView")
            .field("view", &self.key)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}
impl Default for EditorView {
    fn default() -> Self {
        Self::from_text("")
    }
}
impl Drop for EditorView {
    fn drop(&mut self) {
        self.flush_cancellations();
    }
}

impl EditorView {
    /// Opens a standalone editable document with the default palette and metrics.
    pub fn from_text(text: &str) -> Self {
        Self::new(text, EditorViewConfig::default(), EditorTheme::default())
    }
    /// Opens a standalone editable document.
    pub fn new(text: &str, config: EditorViewConfig, theme: EditorTheme) -> Self {
        Self::with_grammar(text, Box::new(FretGrammar), config, theme)
    }
    /// Standalone editor with an explicit syntax provider.
    pub fn with_grammar(
        text: &str,
        grammar: Box<dyn SyntaxProvider>,
        config: EditorViewConfig,
        theme: EditorTheme,
    ) -> Self {
        let mut store = EditorStore::new();
        let doc = store.open_document(text, SettlementMode::Standalone);
        let key = store.open_view(doc).unwrap();
        Self::attach(Rc::new(RefCell::new(store)), key, config, theme, grammar).unwrap()
    }
    /// Attaches to a live view. Other views observe committed revisions on preparation.
    pub fn from_store(store: SharedEditorStore, key: ViewKey) -> Option<Self> {
        Self::attach(
            store,
            key,
            EditorViewConfig::default(),
            EditorTheme::default(),
            Box::new(FretGrammar),
        )
    }
    /// Attach with the supplied configuration in effect before initial syntax work.
    pub fn attach(
        store: SharedEditorStore,
        key: ViewKey,
        config: EditorViewConfig,
        theme: EditorTheme,
        grammar: Box<dyn SyntaxProvider>,
    ) -> Option<Self> {
        let state = store.try_borrow().ok()?;
        let view = state.view(key)?;
        let doc = view.document();
        let d = state.document(doc)?;
        let rope = d.rope().clone();
        let selection = view.selection().clone();
        let store_selection_gen = view.selection_generation();
        let revision = d.revision();
        let default_line_height =
            config.effective_font_size() * config.effective_line_height_mult();
        let mut viewport = VirtualLineViewport::new(ViewportConfig::default().with(|v| {
            v.overscan_lines = config.overscan_lines;
            v.default_line_height = default_line_height;
        }));
        *viewport.folds_mut() = view.folds().clone();
        drop(state);
        // A target can be remounted without changing document identity. Store
        // handles alone are unique only within a single allocation.
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut identity = DefaultHasher::new();
        (Rc::as_ptr(&store), doc).hash(&mut identity);
        let doc_id = identity.finish();
        viewport.attach_editor(doc_id);
        let mut editor = Self {
            life: Rc::new(()),
            target_life: Rc::new(()),
            doc_id,
            pointer: input::PointerState {
                drag_mode: DragMode::None,
                drag_rehit_pending: false,
                last_pointer_pos: None,
                minimap_interaction: Default::default(),
            },
            blink: input::CaretBlink {
                focused: false,
                caret_blink_visible: false,
                last_blink_ns: 0,
            },
            input: target::InputSession {
                ime_preedit: None,
                ime_saved_folds: None,
                generation: None,
                linked: Vec::new(),
                pending: None,
                session: Default::default(),
                selection_gen: 0,
                composition_gen: 0,
                clauses: Vec::new(),
                protected: false,
            },
            ide: ide::IdeState {
                generations: Default::default(),
                pending: Default::default(),
                transition: None,
                completion: None,
                snippet: Default::default(),
                hints: Vec::new(),
                ghost: String::new(),
                dirty: false,
                preferred_eol: LineEnding::Lf,
                diagnostic_counts: (0, 0),
                diagnostics: Default::default(),
                owner_decorations: Default::default(),
                incremental: Default::default(),
                reset_owners: Default::default(),
                pending_ticks: Default::default(),
                overview_markers: Vec::new(),
                git_diffs: Vec::new(),
                saved: rope.clone(),
                indent_label: format!("Spaces: {}", config.effective_tab_width()),
            },
            last_commit_result: None,
            detached: false,
            store_selection_gen,
            pending_selection: None,
            tracked_proposals: Vec::new(),
            pending_cancel_proposals: Vec::new(),
            pending_cancel_composition: None,
            pending_publish_folds: false,
            isolate: false,
            store,
            key,
            doc,
            selection,
            revision,
            viewport,
            rope,
            frame: Default::default(),
            published_completion: Default::default(),
            work: Default::default(),
            extensions: Default::default(),
            background: Default::default(),
            config,
            theme,
            grammar: Grammar::Owned(grammar.into()),
            search: SearchSession::new(),
            before_input_policy: BeforeInputPolicy::AllowAll,
            before_input_hook: None,
            surface_bounds: Rect::new(0., 0., 800., 600.),
            scroll_x: 0.,
            scroll_y: 0.,
            mono_advance: 8.,
            default_line_height,
            node: None,
            needs_layout: true,
        };
        editor.reset_language();
        editor.synchronize();
        editor.initialize_target();
        Some(editor)
    }
    /// Capture this attachment and its synchronized revision.
    pub fn attachment(&self) -> EditorAttachment {
        EditorAttachment {
            life: Rc::downgrade(&self.life),
            target: None,
            store: Rc::downgrade(&self.store),
            key: self.key,
            doc: self.doc,
            revision: self.revision,
        }
    }
    // A document comparison can survive seat changes. Published input actions cannot.
    fn publication_attachment(&self) -> EditorAttachment {
        EditorAttachment {
            target: Some(Rc::downgrade(&self.target_life)),
            ..self.attachment()
        }
    }
    /// Stable document handle in this store.
    pub fn document_key(&self) -> DocumentKey {
        self.doc
    }
    /// View-local handle.
    pub fn view_key(&self) -> ViewKey {
        self.key
    }
    /// Pending host decisions for this view, excluding sibling proposals.
    pub fn has_pending_host_proposals(&self) -> bool {
        match self.read_attachment() {
            // Never admit a pointer press while the store cannot confirm settlement.
            Err(_) => !self.detached,
            Ok(None) => false,
            Ok(Some(d)) => {
                !self.pending_cancel_proposals.is_empty()
                    || (d.revision() != self.revision && self.tracks_host_proposal())
                    || self
                        .tracked_proposals
                        .iter()
                        .any(|id| d.proposal(*id).is_some())
                    || d.proposals().any(|p| p.source_view() == Some(self.key))
            }
        }
    }
    pub(super) fn tracks_host_proposal(&self) -> bool {
        !self.tracked_proposals.is_empty() || !self.ide.pending.is_empty()
    }
    pub(super) fn track_proposal(&mut self, id: ProposalId) {
        if !self.tracked_proposals.contains(&id) {
            if self.tracked_proposals.len() >= 64 {
                self.tracked_proposals.remove(0);
            }
            self.tracked_proposals.push(id);
        }
    }
    fn queue_proposal_cancellations(&mut self) {
        let mut ids: Vec<ProposalId> = self
            .tracked_proposals
            .iter()
            .copied()
            .chain(self.ide.pending.keys().copied())
            .collect();
        if let Ok(Some(d)) = self.read_attachment() {
            ids.extend(
                d.proposals()
                    .filter(|p| p.source_view() == Some(self.key))
                    .map(|p| p.proposal_id()),
            );
        }
        for id in ids {
            if !self.pending_cancel_proposals.contains(&id) {
                self.pending_cancel_proposals.push(id);
            }
        }
    }
    fn queue_composition_cancellation(&mut self) {
        let generation = self.input.generation.or_else(|| {
            self.store
                .try_borrow()
                .ok()?
                .view(self.key)?
                .composition()
                .map(ActiveComposition::generation)
        });
        if let Some(g) = generation {
            self.pending_cancel_composition = Some(g);
        }
    }
    /// Withdraw this view's remaining proposals and import completed decisions.
    ///
    /// Release any caller-held [`SharedEditorStore`] borrow before calling (and before
    /// dropping a retired view) so withdrawal takes effect immediately; while borrowed,
    /// tracked proposal IDs are deferred without panicking until the next view sync/settle.
    pub fn cancel_pending_host_proposals(&mut self) {
        let shared = Rc::clone(&self.store);
        let borrowed = match shared.try_borrow_mut() {
            Ok(mut store) => {
                self.apply_deferred_cancellations(&mut store);
                store.cancel_view_proposals(self.key);
                true
            }
            Err(_) => false,
        };
        if borrowed {
            self.synchronize();
        } else {
            self.queue_proposal_cancellations();
        }
    }
    pub(super) fn retire_store_state(&mut self) {
        let shared = Rc::clone(&self.store);
        let borrowed = match shared.try_borrow_mut() {
            Ok(mut store) => {
                self.apply_deferred_cancellations(&mut store);
                store.cancel_view_proposals(self.key);
                if let Some(g) = store
                    .view(self.key)
                    .and_then(|v| v.composition())
                    .map(ActiveComposition::generation)
                {
                    store.cancel_composition(self.key, g);
                }
                true
            }
            Err(_) => false,
        };
        if borrowed {
            self.synchronize();
        } else {
            self.queue_proposal_cancellations();
            self.queue_composition_cancellation();
        }
    }
    fn apply_deferred_cancellations(&mut self, store: &mut EditorStore) {
        for id in std::mem::take(&mut self.pending_cancel_proposals) {
            let _ = store.settle_host_proposal(id, HostSettlementDecision::Superseded);
        }
        if let Some(g) = self.pending_cancel_composition.take()
            && store.cancel_composition(self.key, g)
            && let Some(view) = store.view(self.key)
        {
            self.store_selection_gen = view.selection_generation();
        }
        if self.pending_publish_folds {
            self.pending_publish_folds = false;
            if let Some(folds) = store.folds_mut(self.key) {
                *folds = self.viewport.folds().clone();
            }
        }
    }
    // A host callback can retire the view while holding either store guard.
    // Finish scoped withdrawal before importing state so a retired mark cannot reappear.
    pub(super) fn flush_cancellations(&mut self) -> bool {
        if self.pending_cancel_proposals.is_empty()
            && self.pending_cancel_composition.is_none()
            && !self.pending_publish_folds
        {
            return true;
        }
        let shared = Rc::clone(&self.store);
        let Ok(mut store) = shared.try_borrow_mut() else {
            return false;
        };
        self.apply_deferred_cancellations(&mut store);
        true
    }
    /// Install provider scopes for this exact snapshot, falling back to syntax after edits.
    pub fn set_scope_headers(&mut self, headers: Option<ScopeHeaderIndex>) {
        self.work.provider_scopes = headers;
        self.needs_layout = true;
    }
    /// Last synchronized revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Whether both handles still refer to this attachment.
    pub fn is_attached(&self) -> bool {
        self.try_document().is_some()
    }
    /// Borrow the live document only while the view and document handles are valid.
    pub fn try_document(&self) -> Option<Ref<'_, Document>> {
        self.read_attachment().ok().flatten()
    }
    // Keep temporary store contention distinct from a closed or rebound view.
    fn read_attachment(&self) -> Result<Option<Ref<'_, Document>>, std::cell::BorrowError> {
        Ok(Ref::filter_map(self.store.try_borrow()?, |s| {
            (s.view(self.key)?.document() == self.doc)
                .then(|| s.document(self.doc))
                .flatten()
        })
        .ok())
    }
    /// Live document, or `None` after either handle has been closed.
    pub fn document(&self) -> Option<Ref<'_, Document>> {
        self.try_document()
    }
    /// Current rope snapshot.
    pub fn rope(&self) -> &Rope {
        &self.rope
    }
    fn clipboard_selection(&self) -> Option<&SelectionSet> {
        if self.input.protected || self.frame.protected || !self.attachment().is_current() {
            return None;
        }
        let store = self.store.try_borrow().ok()?;
        let view = store.view(self.key)?;
        if view.selection_generation() != self.store_selection_gen
            || self.pending_selection.is_some() && !self.pending_matches(self.revision, view)
        {
            return None;
        }
        Some(&self.selection)
    }
    /// Copy the committed primary selection. Protected, stale and empty selections expose no bytes.
    pub fn selected_text(&self) -> Option<String> {
        let range = self.clipboard_selection()?.primary().range();
        if range.is_empty() {
            return None;
        }
        Some(self.rope.slice(range).ok()?.to_cow().into_owned())
    }
    /// Join non-empty selections in document order, with one LF between slices.
    pub fn copy_selections(&self) -> Option<String> {
        let mut text = String::new();
        for range in self
            .clipboard_selection()?
            .iter()
            .filter(|r| !r.is_collapsed())
        {
            if !text.is_empty() {
                text.push('\n');
            }
            self.rope.slice(range.range()).ok()?.append_to(&mut text);
        }
        (!text.is_empty()).then_some(text)
    }
    /// Cut precisely the copied ranges in one undo group. A synchronous cut requires
    /// standalone settlement, so a deferred host proposal can never delete text later.
    pub fn cut_selections(&mut self, time_ms: u64) -> Option<String> {
        self.cut_selections_if(time_ms, |_| true)
    }
    /// Offer the captured text to a synchronous clipboard writer before committing.
    /// A failed write leaves the document and undo history untouched.
    pub fn cut_selections_if(
        &mut self,
        time_ms: u64,
        write: impl FnOnce(&str) -> bool,
    ) -> Option<String> {
        let text = self.copy_selections()?;
        if self.document()?.settlement_mode() != SettlementMode::Standalone || !write(&text) {
            return None;
        }
        // Empty replacements remap collapsed carets without deleting their next grapheme.
        let (changes, after) = self
            .selection
            .build_insert_text(&self.rope, "")
            .ok()?
            .into_parts();
        let outcome = self
            .apply_change_set_with_outcome(
                &changes,
                after,
                time_ms,
                EditOrigin::UserInput,
                HistoryPolicy::Record(HistoryGroupKind::Isolated),
            )
            .ok()?;
        matches!(
            outcome,
            TransactionOutcome::Committed(_)
                | TransactionOutcome::CommittedWithFollowUpError { .. }
        )
        .then_some(text)
    }
    /// Current view selection.
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }
    /// Last frame, immutable until the next preparation.
    pub fn snapshot(&self) -> &PreparedViewportSnapshot {
        static REVOKED: std::sync::LazyLock<PreparedViewportSnapshot> =
            std::sync::LazyLock::new(|| PreparedViewportSnapshot {
                protected: true,
                ..Default::default()
            });
        if self.is_attached() {
            &self.frame
        } else {
            &REVOKED
        }
    }
    /// Replace paint-only colors.
    pub fn set_theme(&mut self, theme: EditorTheme) {
        self.theme = theme;
        self.invalidate_overview_cache();
    }
    /// Replace metrics, invalidating only layout-affecting settings.
    pub fn set_config(&mut self, config: EditorViewConfig) {
        let c = &self.config;
        if c.horizontal_slice_threshold_bytes != config.horizontal_slice_threshold_bytes
            || c.font_family != config.font_family
            || c.font_size != config.font_size
            || c.text_scale != config.text_scale
            || c.scale_factor != config.scale_factor
            || c.tab_width != config.tab_width
            || c.line_height_multiplier != config.line_height_multiplier
            || c.word_wrap != config.word_wrap
        {
            self.reset_metrics();
        }
        self.viewport.set_overscan_lines(config.overscan_lines);
        self.ide.indent_label = format!("Spaces: {}", config.effective_tab_width());
        self.config = config;
        self.needs_layout = true;
    }
    /// Replace the language provider and restart its pass.
    pub fn set_grammar(&mut self, grammar: Box<dyn SyntaxProvider>) {
        self.synchronize();
        if self.detached {
            return;
        }
        self.grammar = Grammar::Owned(grammar.into());
        self.reset_language();
    }
    /// Set host bounds for the next publication.
    pub fn set_bounds(&mut self, bounds: Rect) {
        self.needs_layout |= bounds != self.surface_bounds;
        self.surface_bounds = bounds;
        self.clamp_scroll_to_extents();
    }
    /// Toggle a provider fold or a manually collapsed interval.
    pub fn toggle_fold_at(&mut self, header_line: usize) -> bool {
        // Toggling cancels composition and restores this tree before applying
        // the toggle. The viewport may contain a temporary splice instead.
        let range = self
            .input
            .ime_saved_folds
            .as_ref()
            .map_or_else(|| self.viewport.folds(), |(saved, _)| saved)
            .all_collapsed_ranges_including_nested()
            .find(|r| r.start_line == header_line)
            .or_else(|| {
                self.structural_folds()
                    .iter()
                    .find(|f| f.range.start_line == header_line)
                    .map(|f| f.range)
            });
        if let Some(r) = range {
            self.toggle_fold_range(r);
            true
        } else {
            false
        }
    }
    /// Toggle a logical interval, retaining nested folds.
    pub fn toggle_fold_range(&mut self, range: FoldRange) {
        self.cancel_preedit();
        if range.end_line >= self.rope.line_count() {
            return;
        }
        self.change_folds(|f| f.toggle_fold(range));
        self.publish_folds();
        self.clamp_scroll_to_extents();
    }
    fn publish_folds(&mut self) {
        self.work.folds_dirty = true;
        if let Ok(mut store) = self.store.try_borrow_mut() {
            if let Some(folds) = store.folds_mut(self.key) {
                *folds = self.viewport.folds().clone();
            }
            self.pending_publish_folds = false;
        } else {
            self.pending_publish_folds = true;
        }
        self.needs_layout = true;
    }
    /// Cumulative cache activity.
    pub fn shaped_cache_stats(&self) -> ShapedCacheStats {
        self.frame.stats()
    }
    /// Active horizontal slice relative to its logical line.
    pub fn cached_line_slice(&self, line: usize) -> Option<Range<usize>> {
        let source = if let Some((_, range)) =
            self.work.queried_slice.as_ref().filter(|(l, _)| *l == line)
        {
            range
        } else {
            &self.frame.map.rows().rfind(|s| s.line == line)?.source
        };
        let start = self.frame.rope.line_start_byte(line)?;
        Some(source.start - start..source.end - start)
    }
    /// Prime viewport storage and draw capacity.
    pub fn prewarm(&mut self, bounds: Rect, cache: &mut TextLayoutCache, out: &mut DrawList) {
        out.clear();
        self.paint(bounds, 1., cache, out);
    }
    /// Borrows the [`VirtualLineViewport`].
    #[inline]
    #[must_use]
    pub fn viewport(&self) -> &VirtualLineViewport {
        &self.viewport
    }

    /// Borrows the installed [`SyntaxProvider`].
    #[inline]
    #[must_use]
    pub fn grammar(&self) -> &dyn SyntaxProvider {
        &*self.grammar
    }

    /// Borrows the active [`SearchSession`].
    #[inline]
    #[must_use]
    pub fn search(&self) -> &SearchSession {
        &self.search
    }

    /// Mutably borrows the [`SearchSession`].
    #[inline]
    pub fn search_mut(&mut self) -> &mut SearchSession {
        self.needs_layout = true;
        self.invalidate_overview_cache();
        &mut self.search
    }

    /// Borrows the current [`EditorViewConfig`].
    #[inline]
    #[must_use]
    pub fn config(&self) -> &EditorViewConfig {
        &self.config
    }

    /// Borrows the current [`EditorTheme`].
    #[inline]
    #[must_use]
    pub fn theme(&self) -> &EditorTheme {
        &self.theme
    }

    /// Returns current `(scroll_x, scroll_y)` in logical pixels.
    #[inline]
    #[must_use]
    pub const fn scroll_offset(&self) -> (f64, f64) {
        (self.scroll_x, self.scroll_y)
    }
    /// Installs the shared batch input policy. Custom callbacks see the retained
    /// text and earlier accepted edits unless the current session is protected.
    pub fn set_before_input_policy(&mut self, policy: BeforeInputPolicy) {
        self.before_input_policy = policy;
    }

    /// Installs a custom before-input validation/transform callback.
    pub fn set_before_input_hook(
        &mut self,
        hook: impl Fn(&EditorBeforeInputEvent<'_>) -> BeforeInputDecision + Send + Sync + 'static,
    ) {
        self.before_input_hook = Some(Arc::new(hook));
    }

    /// Clears any custom before-input hook.
    pub fn clear_before_input_hook(&mut self) {
        self.before_input_hook = None;
    }

    /// Publish revision-local presentation marks without changing provider diagnostics.
    /// Republish after a document edit. A layer's band owner also owns its marks.
    pub fn set_owner_decorations(
        &mut self,
        owner: BlockOwnerId,
        decorations: RangeSet<Decoration>,
    ) {
        let old = self
            .ide
            .owner_decorations
            .remove(&owner)
            .unwrap_or_default();
        let mut before = old.iter().peekable();
        let mut after = decorations.iter().peekable();
        while before.peek().is_some() || after.peek().is_some() {
            if before.peek() == after.peek() {
                before.next();
                after.next();
                continue;
            }
            let (start, end, mark) = match (before.peek(), after.peek()) {
                (Some(a), Some(b)) if a.0 <= b.0 => before.next(),
                (_, Some(_)) => after.next(),
                _ => before.next(),
            }
            .unwrap();
            if mark.style_class() == StyleClass::MetricAffecting {
                let lines = self.rope.byte_to_line(start)..=self.rope.byte_to_line(end);
                if start == end {
                    self.notify_inline_peers(owner, *lines.start());
                }
                self.invalidate_owner_metrics(lines);
            }
        }
        if !decorations.is_empty() {
            self.ide.owner_decorations.insert(owner, decorations);
        }
        self.needs_layout = true;
    }
    /// Remove just this extension's presentation marks.
    pub fn clear_owner_decorations(&mut self, owner: BlockOwnerId) {
        self.clear_incremental_marks(owner);
        if self.ide.owner_decorations.contains_key(&owner) {
            self.set_owner_decorations(owner, RangeSet::empty());
        }
    }
    pub(crate) fn is_band_owner_in_use(&self, owner: BlockOwnerId) -> bool {
        self.block_band(BlockId::new(owner.get())).is_some()
            || self.block_bands(owner).next().is_some()
            || self.work.bands.widths.contains_key(&owner)
            || self.ide.owner_decorations.contains_key(&owner)
            || self.ide.incremental.contains_key(&owner)
            || self.ide.reset_owners.contains(&owner)
            || self.ide.pending_ticks.keys().any(|&(_, o, _)| o == owner)
            || self.frame.owner_overview.has_owner(owner)
            || self
                .extensions
                .layers
                .iter()
                .any(|(_, _, l)| l.band_owner() == Some(owner))
    }

    /// Explicit overview markers supply severity counts. Without markers, wavy and
    /// dotted/dashed underlines count as errors and warnings respectively.
    /// Installs diagnostic underline decorations (`RangeSet<Decoration>`) and optional overview
    /// ruler summaries.
    pub fn set_diagnostics(
        &mut self,
        decorations: RangeSet<Decoration>,
        overview_markers: Vec<OverviewMarker>,
    ) {
        if self
            .ide
            .diagnostics
            .iter()
            .chain(decorations.iter())
            .any(|(_, _, d)| d.style_class() == StyleClass::MetricAffecting)
        {
            self.work.invalidate_chunks();
        }
        self.needs_layout = true;
        self.invalidate_overview_cache();
        self.ide.diagnostics = decorations;
        self.ide.overview_markers = overview_markers;
        self.ide.overview_markers.sort_by_key(|marker| marker.line);
        self.refresh_diagnostics();
    }

    /// Installs sorted VCS diff gutter/minimap markers.
    pub fn set_git_diffs(&mut self, mut markers: Vec<GitDiffMarker>) {
        markers.sort_unstable_by_key(|m| m.line);
        markers.dedup_by_key(|m| m.line);
        self.needs_layout = true;
        self.invalidate_overview_cache();
        self.ide.git_diffs = markers;
    }

    /// Returns extracted structural folds for the current document.
    #[inline]
    #[must_use]
    pub fn structural_folds(&self) -> &[StructuralFold] {
        self.background
            .pass
            .as_ref()
            .map_or(&[], SyntaxPassResult::folds)
    }

    /// Sets focus state; losing focus cancels active drag/minimap scrub and active IME preedit,
    /// and parks caret blinking (`WakeDemand::Parked`).
    pub fn set_focused(&mut self, focused: bool, now_ns: u64) {
        self.needs_layout = true;
        self.blink.focused = focused;
        self.blink.caret_blink_visible = focused;
        self.blink.last_blink_ns = now_ns;
        if !focused {
            self.cancel_selection_drag();
            self.pointer.drag_mode = DragMode::None;
            self.pointer.minimap_interaction.pointer_up();
            self.pointer.last_pointer_pos = None;
            self.cancel_preedit();
        }
    }

    /// Returns whether this editor surface currently owns keyboard focus.
    #[inline]
    #[must_use]
    pub const fn is_focused(&self) -> bool {
        self.blink.focused
    }

    /// Advances caret blink phase using caller-injected monotonic time `now_ns` (never reads an
    /// ambient OS clock), advancing by exact integer intervals to prevent cumulative phase drift.
    /// Returns `true` when caret visibility toggled.
    pub fn tick_blink(&mut self, now_ns: u64) -> bool {
        if !self.blink.focused || self.config.caret_blink_interval_ms == 0 {
            let target = self.blink.focused;
            let changed = self.blink.caret_blink_visible != target;
            self.needs_layout |= changed;
            self.blink.caret_blink_visible = target;
            return changed;
        }
        let interval_ns = u64::from(self.config.caret_blink_interval_ms).saturating_mul(1_000_000);
        let elapsed = now_ns.saturating_sub(self.blink.last_blink_ns);
        let steps = elapsed / interval_ns;
        if steps > 0 {
            self.blink.last_blink_ns = self
                .blink
                .last_blink_ns
                .saturating_add(steps.saturating_mul(interval_ns));
            if steps % 2 == 1 {
                self.needs_layout = true;
                self.blink.caret_blink_visible = !self.blink.caret_blink_visible;
                return true;
            }
        }
        false
    }

    /// Reports the exact [`WakeDemand`] needed by the host scheduler:
    /// - [`WakeDemand::ContinuousFrame`] while a drag hit still needs to settle, or
    ///   during active drag edge-scrolling when the dragged edge
    ///   still has remaining scroll travel;
    /// - [`WakeDemand::OneShotDeadline`] for active caret blinking while focused;
    /// - [`WakeDemand::ContinuousFrame`] during cooperative background work, even without focus.
    /// - [`WakeDemand::Parked`] whenever idle.
    #[must_use]
    pub fn wake_demand(&self, now_ns: u64) -> WakeDemand {
        if !self.is_attached() {
            return WakeDemand::Parked;
        }
        if self.pointer.drag_rehit_pending
            || self.work.pending_sizing
            || self.work_pending()
            || (self.blink.focused
                && self.config.max_off_viewport_measurements_per_frame > 0
                && !self.work.queue.is_empty())
        {
            return WakeDemand::ContinuousFrame;
        }
        if self.pointer.drag_mode.selecting()
            && let Some(pos) = self.pointer.last_pointer_pos
        {
            let regions = self.layout_regions();
            let (max_x, max_y) = self.scroll_limits(&regions);
            let can_scroll_up = pos[1] < regions.code_rect.y && self.scroll_y > 0.0;
            let can_scroll_down = pos[1] > regions.code_rect.y + regions.code_rect.height
                && self.scroll_y + 0.5 < max_y;
            let can_scroll_left =
                !self.config.word_wrap && pos[0] < regions.code_rect.x && self.scroll_x > 0.0;
            let can_scroll_right = !self.config.word_wrap
                && pos[0] > regions.code_rect.x + regions.code_rect.width
                && self.scroll_x + 0.5 < max_x;
            if can_scroll_up || can_scroll_down || can_scroll_left || can_scroll_right {
                return WakeDemand::ContinuousFrame;
            }
        }
        if !self.blink.focused || self.config.caret_blink_interval_ms == 0 {
            return WakeDemand::Parked;
        }
        let interval_ns = u64::from(self.config.caret_blink_interval_ms).saturating_mul(1_000_000);
        let base = self
            .blink
            .last_blink_ns
            .max(now_ns.saturating_sub(interval_ns));
        WakeDemand::OneShotDeadline {
            deadline_ns: base.saturating_add(interval_ns),
        }
    }
    /// Computes the editor bands.
    pub fn layout_regions(&self) -> EditorLayoutRegions {
        let bounds = self.surface_bounds;
        let minimap_w = if self.config.show_minimap && bounds.width > 180.0 {
            self.config.minimap.width.clamp(32.0, bounds.width * 0.35)
        } else {
            0.0
        };
        let minimap_rect = Rect::new(
            bounds.x + bounds.width - minimap_w,
            bounds.y,
            minimap_w,
            bounds.height,
        );

        let (gutter_w, num_w, fold_w) = if self.config.show_gutter {
            let digits = decimal_digits(self.rope().line_count().max(1)).max(3);
            let num_w = if self.config.show_line_numbers {
                (digits as f32) * self.mono_advance + 16.0
            } else {
                0.0
            };
            let fold_w = if self.config.show_fold_column {
                (self.default_line_height * 0.85).clamp(16.0, 28.0)
            } else {
                0.0
            };
            let total = (num_w + fold_w + 4.0).min((bounds.width - minimap_w) * 0.45);
            (
                total,
                num_w.min(total),
                fold_w.min((total - num_w).max(0.0)),
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        let gutter_rect = Rect::new(bounds.x, bounds.y, gutter_w, bounds.height);
        let line_number_rect = Rect::new(bounds.x, bounds.y, num_w, bounds.height);
        let fold_column_rect = Rect::new(bounds.x + num_w, bounds.y, fold_w, bounds.height);
        let gutter_w = gutter_w + self.work.custom_width;
        let code_x = bounds.x + gutter_w;
        let code_w = (bounds.width - gutter_w - minimap_w).max(0.0);
        let code_rect = Rect::new(code_x, bounds.y, code_w, bounds.height);

        EditorLayoutRegions {
            surface_bounds: bounds,
            gutter_rect,
            line_number_rect,
            fold_column_rect,
            code_rect,
            minimap_rect,
        }
    }

    // ------------------------------------------------------------------------
    fn scroll_limits(&self, regions: &EditorLayoutRegions) -> (f64, f64) {
        let max_x = if self.config.word_wrap {
            0.0
        } else {
            let code_w = f64::from(regions.code_rect.width.max(0.0));
            let content_w = if !self.frame.map.cache.slots.is_empty() {
                self.work.max_content_width()
            } else {
                (self.rope().len_bytes() as f64) * f64::from(self.mono_advance.max(4.0))
            };
            let pad = f64::from(self.config.code_padding_left + self.config.code_padding_right);
            let content_w = self
                .work
                .bands
                .widths
                .values()
                .map(|&w| f64::from(w))
                .fold(content_w, f64::max);
            (content_w + pad - code_w).max(0.0)
        };
        let total_vis = self
            .viewport
            .folds()
            .visible_line_count(self.rope().line_count());
        let total_h = self.viewport.extents().total_height(total_vis);
        let max_y = (total_h - f64::from(regions.code_rect.height.max(0.0))).max(0.0);
        (max_x, max_y)
    }

    /// Maximum horizontal and vertical offsets for the current document and viewport.
    pub fn current_scroll_limits(&self) -> (f64, f64) {
        self.scroll_limits(&self.layout_regions())
    }

    /// Whether a change to this view still needs a layout pass.
    pub fn needs_layout(&self) -> bool {
        self.needs_layout
    }

    fn clamp_scroll_to_extents(&mut self) {
        let (max_x, max_y) = self.current_scroll_limits();
        self.scroll_x = if self.config.word_wrap || !self.scroll_x.is_finite() {
            0.0
        } else if self.work.widths_pending_remeasure {
            self.scroll_x.max(0.)
        } else {
            self.scroll_x.clamp(0.0, max_x)
        };
        let next = self.scroll_y.clamp(0., max_y);
        self.compensate_to(next);
    }

    /// Align a logical line with a viewport-relative Y, preserving the input session.
    pub fn scroll_line_to_viewport_y(&mut self, line: usize, offset_y: f64) {
        if line < self.rope.line_count() {
            self.set_scroll_internal(self.scroll_x, self.anchor_origin(line) - offset_y, false);
        }
    }
    /// Set hover feedback for a currently published sticky action.
    pub fn set_sticky_hover(&mut self, action: Option<OverlayActionId>) {
        self.frame.sticky_hover = action.and_then(|id| {
            self.frame
                .hits
                .iter()
                .find(|r| r.action() == id)
                .and_then(|r| r.sticky)
        });
    }
    /// Reveal a pinned header directly below the remaining parent rows.
    pub fn jump_to_sticky_header(
        &mut self,
        hit: StickyScrollHit,
        cache: &mut TextLayoutCache,
    ) -> bool {
        self.ensure_frame(cache);
        if !self.frame.hits.iter().any(|r| r.sticky == Some(hit))
            || self
                .try_document()
                .is_none_or(|d| d.revision() != hit.revision)
        {
            return false;
        }
        self.scroll_line_to_viewport_y(
            hit.header_line,
            hit.stack_index as f64 * f64::from(self.default_line_height),
        );
        self.ensure_frame(cache);
        true
    }
    /// Set a clamped document-space origin.
    pub fn set_scroll(&mut self, scroll_x: f64, scroll_y: f64) {
        self.set_scroll_internal(scroll_x, scroll_y, true);
    }

    fn set_scroll_internal(&mut self, scroll_x: f64, scroll_y: f64, mark_drag_rehit: bool) {
        self.needs_layout = true;
        let old = self.scroll_offset();
        self.scroll_x = if scroll_x.is_finite() {
            scroll_x.max(0.0)
        } else {
            0.0
        };
        self.scroll_y = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let previous = self.work.compensation;
        self.clamp_scroll_to_extents();
        self.work.compensation = previous;
        if !mark_drag_rehit {
            self.pointer.drag_rehit_pending = false;
        } else if self.pointer.drag_mode.selecting()
            && self.input.ime_preedit.is_none()
            && self.scroll_offset() != old
        {
            self.pointer.drag_rehit_pending = true;
        }
    }

    /// Applies incremental wheel/trackpad scroll deltas `(delta_x, delta_y)`.
    pub fn scroll_by(&mut self, delta_x: f64, delta_y: f64) {
        self.set_scroll(self.scroll_x + delta_x, self.scroll_y + delta_y);
    }

    /// Scrolls smoothly just enough to bring the primary caret into the visible code viewport.
    pub fn ensure_primary_caret_visible(&mut self, text_cache: &mut TextLayoutCache) {
        // The initial caret query can itself prepare the queued user scroll.
        self.pointer.drag_rehit_pending = false;
        let mut scrolled_y = false;
        for _ in 0..4 {
            let Some(caret) = self.primary_caret_rect(text_cache) else {
                return;
            };
            let code = self.frame.regions.code_rect;
            let top = code.y + self.frame.top_occlusion_px();
            let delta = if caret.y < top {
                caret.y - top
            } else if caret.y + caret.height > code.y + code.height {
                caret.y + caret.height - code.y - code.height
            } else {
                break;
            };
            if delta.abs() < 0.5 {
                break;
            }
            let prev_y = self.scroll_y;
            self.set_scroll_internal(self.scroll_x, self.scroll_y + f64::from(delta), false);
            if self.scroll_y != prev_y {
                scrolled_y = true;
            }
            if (self.scroll_y - prev_y).abs() < 0.5 {
                break;
            }
        }
        if self.config.word_wrap {
            if scrolled_y {
                self.ensure_frame(text_cache);
            }
            return;
        }
        // A newly resident preceding slice may replace an estimated advance.
        for _ in 0..4 {
            let Some(caret) = self.primary_caret_rect(text_cache) else {
                return;
            };
            self.measure_focus_width();
            let code = self.frame.regions.code_rect;
            let left = code.x + self.config.code_padding_left;
            let right = code.x + code.width - 8. - caret.width;
            if right <= left {
                break;
            }
            let delta = caret.x - caret.x.clamp(left, right);
            if delta.abs() < 0.01 {
                break;
            }
            let prev_x = self.scroll_x;
            self.set_scroll_internal(self.scroll_x + f64::from(delta), self.scroll_y, false);
            self.ensure_frame(text_cache);
            if (self.scroll_x - prev_x).abs() < 0.01 {
                break;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Search Wiring
    // ------------------------------------------------------------------------
    /// Installs a search query (literal or linear NFA regex) on the embedded [`SearchSession`].
    pub fn set_search_query(&mut self, query: SearchQuery) -> Result<(), RegexError> {
        self.search_mut().set_query(query)
    }

    /// Jumps to and selects the next search match after the primary caret.
    pub fn find_next_match(&mut self, text_cache: &mut TextLayoutCache) -> bool {
        let from = self.selection().primary().to();
        let Some(hit) = self.search.find_next(&self.rope, from) else {
            return false;
        };
        self.unfold_and_select(hit.start, hit.end, text_cache);
        true
    }

    /// Jumps to and selects the previous search match before the primary caret.
    pub fn find_prev_match(&mut self, text_cache: &mut TextLayoutCache) -> bool {
        let from = self.selection().primary().from();
        let Some(hit) = self.search.find_prev(&self.rope, from) else {
            return false;
        };
        self.unfold_and_select(hit.start, hit.end, text_cache);
        true
    }

    fn unfold_and_select(&mut self, from: usize, to: usize, text_cache: &mut TextLayoutCache) {
        self.cancel_preedit();
        self.ide.completion = None;
        self.ide.snippet = SnippetSession::default();
        let rope_ref = self.rope().clone();
        self.change_folds(|folds| {
            folds.unfold_containing(&rope_ref, from);
            folds.unfold_containing(&rope_ref, to);
        });
        self.publish_folds();
        self.clamp_scroll_to_extents();
        self.set_selection(SelectionSet::single(SelectionRange::new(from, to)));
        self.ensure_primary_caret_visible(text_cache);
    }
}
fn decimal_digits(mut n: usize) -> usize {
    let mut digits = 1usize;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    digits
}

impl EditorView {
    /// Whether the primary caret occupies the first visual row in the prepared layout.
    pub fn is_at_first_visual_line(&self) -> bool {
        self.at_visual_edge(false)
    }
    /// Whether the primary caret occupies the last visual row in the prepared layout.
    pub fn is_at_last_visual_line(&self) -> bool {
        self.at_visual_edge(true)
    }
    fn at_visual_edge(&self, last: bool) -> bool {
        let caret = self.selection.primary();
        let folds = self.viewport.folds();
        let visible = folds.doc_line_to_visible(self.rope.byte_to_line(caret.head));
        let edge = if last {
            folds
                .visible_line_count(self.rope.line_count())
                .saturating_sub(1)
        } else {
            0
        };
        if visible != edge || !self.is_attached() {
            return false;
        }
        if !self.config.word_wrap {
            return true;
        }
        let Some(range) = self
            .rope
            .line_content_range(folds.visible_line_to_doc(edge))
        else {
            return false;
        };
        let (byte, affinity) = if last {
            (range.end, VisualAffinity::Upstream)
        } else {
            (range.start, VisualAffinity::Downstream)
        };
        self.frame
            .byte_rect(caret.head, caret.affinity)
            .zip(self.frame.byte_rect(byte, affinity))
            .is_some_and(|(a, b)| (a.y - b.y).abs() < 0.01)
    }
}

#[cfg(test)]
mod embedded_tests {
    use super::*;
    #[test]
    fn syntax_waits_for_the_owner() {
        let mut v = EditorView::new(
            "one\ntwo\nthree",
            EditorViewConfig::default().with(|c| c.deferred_syntax = true),
            EditorTheme::dark(),
        );
        assert_eq!(v.syntax_lines_scanned(), 0);
        v.set_grammar(Box::new(FretGrammar));
        for edit in [false, true] {
            if edit {
                v.insert_text("new", BeforeInputKind::InsertText, 1)
                    .unwrap();
            }
            assert!(v.background_pending());
            assert_eq!(v.syntax_lines_scanned(), 0);
            while v.advance_background_work(StepBudget::new(1, 256, 256)) {}
            assert!(v.syntax_pass().is_some());
            assert!(v.syntax_lines_scanned() > 0);
        }
    }
    #[test]
    fn visual_edges_include_wraps_and_skip_folded_tail() {
        let mut v = EditorView::new(
            "one two three four five six seven eight nine ten\nsecond\nlast",
            EditorViewConfig::default().with(|c| {
                c.show_gutter = false;
                c.show_minimap = false;
                c.word_wrap = true
            }),
            EditorTheme::dark(),
        );
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 110., 500.);
        v.prepare_frame(bounds, &mut cache);
        assert!(v.is_at_first_visual_line());
        assert!(!v.is_at_last_visual_line());
        v.set_selection(SelectionSet::caret(
            v.rope().line_content_range(0).unwrap().end,
        ));
        v.prepare_frame(bounds, &mut cache);
        assert!(!v.is_at_first_visual_line());
        assert!(!v.is_at_last_visual_line());
        v.toggle_fold_range(FoldRange::new(0, 2));
        v.prepare_frame(bounds, &mut cache);
        assert!(v.is_at_last_visual_line());
    }
    #[test]
    fn shared_store_read_borrow_defers_focus_pointer_and_fold_without_panicking() {
        let mut store = EditorStore::new();
        let doc = store.open_document(
            "first line\nsecond line\nthird line",
            SettlementMode::Standalone,
        );
        let k1 = store.open_view(doc).unwrap();
        let k2 = store.open_view(doc).unwrap();
        let store = Rc::new(RefCell::new(store));
        let mut v1 = EditorView::from_store(store.clone(), k1).unwrap();
        let v2 = EditorView::from_store(store.clone(), k2).unwrap();
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 400., 200.);
        v1.prepare_frame(bounds, &mut cache);
        v1.set_focused(true, 0);

        v1.ime_set_preedit(Some(ActivePreedit::new(0, "pre", 3..3)))
            .unwrap();
        {
            let _doc = v2.document().unwrap();
            v1.set_focused(false, 0);
            assert!(v1.active_preedit().is_none());
            assert!(matches!(
                v1.execute_command(CommandId::Undo, 0),
                Err(TransactionError::InvalidHandle)
            ));
        }
        v1.synchronize();
        assert!(store.borrow().view(k1).unwrap().composition().is_none());

        v1.set_focused(true, 0);
        v1.ime_set_preedit(Some(ActivePreedit::new(0, "mark", 4..4)))
            .unwrap();
        {
            let _doc = v2.document().unwrap();
            let _ = v1.pointer_down([10., 10.], 1, EditorModifiers::default(), 0, &mut cache);
            assert!(v1.active_preedit().is_none());
            v1.toggle_fold_range(FoldRange::new(0, 1));
        }
        v1.synchronize();
        assert!(store.borrow().view(k1).unwrap().composition().is_none());
        assert!(store.borrow().view(k1).unwrap().folds().is_line_hidden(1));
    }
    #[test]
    fn word_wrap_ensure_primary_caret_visible_settles_frame_and_caret() {
        let mut text = String::new();
        for i in 0..30 {
            text.push_str(&format!(
                "line {i}: long wrapped paragraph with many words to force multi-row wrapping\n"
            ));
        }
        let mut v = EditorView::new(
            &text,
            EditorViewConfig::default().with(|c| {
                c.show_gutter = false;
                c.show_minimap = false;
                c.word_wrap = true;
            }),
            EditorTheme::dark(),
        );
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 160., 120.);
        v.prepare_frame(bounds, &mut cache);
        v.set_selection(SelectionSet::caret(v.rope().len_bytes()));
        v.ensure_primary_caret_visible(&mut cache);
        assert!(!v.needs_layout());
        let caret = v.frame.caret.expect("settled caret rect");
        let code = v.snapshot().regions().code_rect;
        assert!(caret.y >= code.y - 0.5);
        assert!(caret.y + caret.height <= code.y + code.height + 0.5);
    }
}
