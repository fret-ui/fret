//! Durable documents, cooperative work and revision-bound review projections.
use fret_editor::*;
use fret_editor_ai::{AiStreamPacket::*, *};
use fret_editor_core::RustGrammar;
use fret_editor_diff::*;
use std::collections::VecDeque;

// The actual editor kernel, collected as a single browsable Rust source file.
const KERNEL: &str = concat!(
    "pub mod rope {\n",
    include_str!("../../../../kits/fret-editor-core/src/rope.rs"),
    "}\n\npub mod selection {\n",
    include_str!("../../../../kits/fret-editor-core/src/selection.rs"),
    "}\n\npub mod search {\n",
    include_str!("../../../../kits/fret-editor-core/src/search.rs"),
    "}\n"
);

const ROUTE: &str = r#"use glam::Vec2;

#[derive(Clone, Debug, Default)]
pub struct Route {
    points: Vec<Vec2>,
    distance: f32,
}

impl Route {
    /// Resample a trail at fixed intervals in world space.
    pub fn resample(&self, spacing: f32) -> Vec<Vec2> {
        let mut samples = Vec::new();
        let mut offset = 0.0;

        for segment in self.points.windows(2) {
            let start = segment[0];
            let end = segment[1];
            let length = start.distance(end);

            // Carry the distance to the next sample across segments.
            while offset < length {
                let t = offset / length;
                let position = start + (end - start) * t;
                samples.push(position);
                offset += spacing;
            }
            offset -= length;
        }
        samples
    }

    /// Extend the path and update the running distance.
    pub fn push(&mut self, point: Vec2) {
        if let Some(last) = self.points.last() {
            self.distance += last.distance(point);
        }
        self.points.push(point);
    }

    pub fn length(&self) -> f32 {
        self.distance
    }

    pub fn clear(&mut self) {
        self.points = Vec::new();
        self.distance = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_follow_the_corner() {
        let mut route = Route::default();
        route.push(Vec2::ZERO);
        route.push(Vec2::new(3.0, 0.0));
        route.push(Vec2::new(3.0, 4.0));

        assert_eq!(route.length(), 7.0);
        let samples = route.resample(2.0);
        assert_eq!(samples.len(), 4);
        assert_eq!(samples[2], Vec2::new(3.0, 1.0));
    }

    #[test]
    fn clear_resets_distance() {
        let mut route = Route::default();
        route.push(Vec2::ZERO);
        route.push(Vec2::X);
        route.clear();
        assert_eq!(route.length(), 0.0);
    }
}
"#;

pub struct Proposal {
    pub title: &'static str,
    before: &'static str,
    after: &'static str,
}

// Small, independent comparisons. Only one packet (including FinishHunk) per tick.
pub const PROPOSALS: [Proposal; 4] = [
    Proposal {
        title: "Validate sample spacing",
        before: "        let mut samples = Vec::new();",
        after: "        if !spacing.is_finite() || spacing <= 0.0 {\n            return Vec::new();\n        }\n        let mut samples = Vec::with_capacity(self.points.len());",
    },
    Proposal {
        title: "Skip degenerate edges",
        before: "            let length = start.distance(end);",
        after: "            let length = start.distance(end);\n            if length <= f32::EPSILON { continue; }",
    },
    Proposal {
        title: "Use vector interpolation",
        before: "                let position = start + (end - start) * t;\n                samples.push(position);",
        after: "                samples.push(start.lerp(end, t));",
    },
    Proposal {
        title: "Reuse the point buffer",
        before: "        self.points = Vec::new();",
        after: "        self.points.clear();",
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Ghost,
    Code,
    Split,
    Inline,
}
impl Mode {
    pub fn review(self) -> bool {
        matches!(self, Self::Split | Self::Inline)
    }
}

pub fn issue(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

fn committed(result: TransactionOutcome) -> Result<(), String> {
    match result {
        TransactionOutcome::Committed(_)
        | TransactionOutcome::CommittedWithFollowUpError { .. } => Ok(()),
        _ => Err("Edit was not committed".into()),
    }
}

pub struct Pane {
    pub view: Box<EditorView>,
    pub sticky: StickyScrollHandle,
    pub minimap: bool,
    pub initial_line: Option<usize>,
}
impl Pane {
    fn new(store: &SharedEditorStore, source: &str, review: bool, line: usize) -> Self {
        let doc = store
            .borrow_mut()
            .open_document(source, SettlementMode::Standalone);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let config = EditorViewConfig::default().with(|c| {
            c.deferred_syntax = true;
            c.font_size = if review { 14. } else { 16. };
            c.line_height_multiplier = 1.375;
            c.minimap.width = 90.;
            c.show_minimap = !review;
            c.highlight_active_line = !review;
            c.caret_blink_interval_ms = 0;
            c.max_off_viewport_measurements_per_frame = 16;
        });
        let mut view = Box::new(
            EditorView::attach(
                store.clone(),
                key,
                config,
                EditorTheme::dark(),
                Box::new(RustGrammar),
            )
            .unwrap(),
        );
        let layer = StickyScrollLayer::default();
        let sticky = layer.handle();
        if !review {
            view.add_layer(layer);
        }
        view.set_selection(SelectionSet::caret(
            view.rope().line_start_byte(line).unwrap_or(0),
        ));
        Self {
            view,
            sticky,
            minimap: !review,
            initial_line: Some(line.saturating_sub(2)),
        }
    }
}

pub struct Stream {
    pub session: AiEditSession,
    pub ghost: GhostDiffSession,
    pub paused: bool,
    packets: VecDeque<(AiHunkId, AiStreamPacket)>,
    due_ms: u64,
    pub selected: Option<AiHunkId>,
}
impl Stream {
    fn new(store: &SharedEditorStore, view: &mut EditorView, id: u64) -> Self {
        let session = AiEditSession::new(
            AiSessionId(id),
            &store.borrow(),
            view.document_key(),
            Default::default(),
        )
        .unwrap();
        let mut packets = VecDeque::new();
        for (i, p) in PROPOSALS.iter().enumerate() {
            // A restart takes a new snapshot. Never overwrite intervening user edits.
            let Some(range) = view.rope().find_from(p.before, 0) else {
                continue;
            };
            if view.rope().find_from(p.after, 0).is_some() {
                continue;
            }
            let hunk_id = AiHunkId(i as u64);
            packets.push_back((
                hunk_id,
                BeginHunk {
                    hunk_id,
                    base_revision: view.revision(),
                    range,
                    expected_base: p.before.into(),
                    seq: StreamSeq(0),
                },
            ));
            let mut n = 1;
            for chunk in p.after.as_bytes().chunks(6) {
                packets.push_back((
                    hunk_id,
                    DeltaChunk {
                        hunk_id,
                        seq: StreamSeq(n),
                        chunk: std::str::from_utf8(chunk).expect("ASCII proposal").into(),
                    },
                ));
                n += 1;
            }
            packets.push_back((
                hunk_id,
                FinishHunk {
                    hunk_id,
                    seq: StreamSeq(n),
                },
            ));
        }
        Self {
            session,
            ghost: GhostDiffSession::attach(view),
            packets,
            due_ms: 0,
            paused: false,
            selected: None,
        }
    }
    pub fn pending(&self) -> bool {
        !self.packets.is_empty()
    }
    pub fn delay(&self, now: u64) -> Option<u64> {
        (self.pending() && !self.paused).then(|| self.due_ms.saturating_sub(now))
    }
    pub fn state(&self, id: AiHunkId) -> Option<HunkState> {
        self.session.hunk(id).map(AiHunk::state)
    }
    pub fn unresolved(&self) -> impl Iterator<Item = AiHunkId> + '_ {
        self.session
            .hunks()
            .filter(|h| {
                matches!(
                    h.state(),
                    HunkState::Ready | HunkState::Conflicted { .. } | HunkState::Streaming
                )
            })
            .map(AiHunk::id)
    }
    pub fn reconcile(&mut self, store: &EditorStore) {
        self.session.reconcile(store);
        if !self.unresolved().any(|id| Some(id) == self.selected) {
            let next = self.unresolved().next();
            self.selected = next;
        }
    }
    pub fn tick(&mut self, store: &EditorStore, now: u64) -> Result<(), String> {
        self.reconcile(store);
        if self.delay(now) == Some(0)
            && let Some((id, packet)) = self.packets.pop_front()
        {
            if matches!(self.state(id), None | Some(HunkState::Streaming)) {
                // A long pause with many edits can evict the original revision log.
                // Retire the obsolete transport without throwing away the editor.
                match self.session.apply_packet(store, packet) {
                    Ok(_) => (),
                    Err(AiError::UnavailableBase(_)) => self.packets.clear(),
                    Err(e) => return Err(issue(e)),
                }
                self.due_ms = now + 55;
                self.reconcile(store);
            } else {
                self.packets.retain(|(key, _)| *key != id);
            }
        }
        Ok(())
    }
    pub fn resolve(
        &mut self,
        store: &mut EditorStore,
        key: ViewKey,
        action: GhostDiffAction,
        time: u64,
    ) -> Result<(), String> {
        self.reconcile(store);
        match action {
            GhostDiffAction::Accept(id) => committed(
                self.session
                    .accept_hunk(store, key, id, time)
                    .map_err(issue)?,
            )?,
            GhostDiffAction::Reject(id) => self.session.reject_hunk(id).map_err(issue)?,
            GhostDiffAction::AcceptAll => {
                if self.pending() {
                    return Err("Wait for the stream to finish".into());
                }
                committed(
                    self.session
                        .accept_all(store, key, AcceptAllPolicy::RejectOnAnyConflict, time)
                        .map_err(issue)?,
                )?;
            }
            GhostDiffAction::RejectAll => {
                self.packets.clear();
                for id in self.unresolved().collect::<Vec<_>>() {
                    self.session.reject_hunk(id).map_err(issue)?;
                }
            }
        }
        self.reconcile(store);
        Ok(())
    }
}

pub enum Projection {
    Split(Box<SideBySideDiffCoordinator>),
    Inline(UnifiedInlineDiffView),
}
pub struct Review {
    pub base: Pane,
    pub target: Pane,
    pub leader: DiffPane,
    pub projection: Option<Projection>,
    pub index: usize,
    revisions: [u64; 2],
    undo: Vec<DiffPane>,
    redo: Vec<DiffPane>,
}
impl Review {
    fn new(store: &SharedEditorStore) -> Self {
        let modified = PROPOSALS
            .iter()
            .fold(ROUTE.to_owned(), |s, p| s.replacen(p.before, p.after, 1));
        Self {
            base: Pane::new(store, ROUTE, true, 0),
            target: Pane::new(store, &modified, true, 0),
            leader: DiffPane::Right,
            projection: None,
            index: 0,
            revisions: [0; 2],
            undo: vec![],
            redo: vec![],
        }
    }
    pub fn doc(&self) -> Option<&DiffDocument> {
        Some(match self.projection.as_ref()? {
            Projection::Split(pair) => pair.document(),
            Projection::Inline(inline) => inline.document(),
        })
    }
    pub fn count(&self) -> usize {
        self.doc().map_or(0, |d| d.hunks().len())
    }
    pub fn project(&mut self, mode: Mode, cache: &mut TextLayoutCache) -> Result<(), String> {
        let left = &mut self.base.view;
        let right = &mut self.target.view;
        match self.projection.take() {
            Some(Projection::Split(mut pair)) => {
                pair.detach(left, right);
            }
            Some(Projection::Inline(mut inline)) => {
                inline.detach(right);
            }
            None => (),
        }
        self.revisions = [left.revision(), right.revision()];
        let doc = diff(left.rope(), right.rope(), DiffOptions::default());
        self.index = self.index.min(doc.hunks().len().saturating_sub(1));
        self.projection = Some(if mode == Mode::Split {
            Projection::Split(Box::new(
                SideBySideDiffCoordinator::attach(doc, left, right).map_err(issue)?,
            ))
        } else {
            Projection::Inline(UnifiedInlineDiffView::attach(doc, right, cache).map_err(issue)?)
        });
        self.leader = DiffPane::Right;
        Ok(())
    }
    fn writer(&mut self, side: DiffPane) -> &mut EditorView {
        match side {
            DiffPane::Left => &mut self.base.view,
            DiffPane::Right => &mut self.target.view,
        }
    }
    pub fn resolve(&mut self, action: HunkAction, now: u64) -> Result<(), String> {
        let doc = self.doc().ok_or("No comparison")?;
        let (l, r) = (&self.base.view, &self.target.view);
        if self.revisions != [l.revision(), r.revision()]
            || !l.attachment().is_current()
            || !r.attachment().is_current()
        {
            return Err("Comparison changed".into());
        }
        let (side, id, plan) = match action {
            HunkAction::Accept(id) => (
                DiffPane::Left,
                id,
                doc.plan_accept_hunk(id, l.rope(), r.rope()),
            ),
            HunkAction::Reject(id) => (
                DiffPane::Right,
                id,
                doc.plan_reject_hunk(id, l.rope(), r.rope()),
            ),
        };
        let plan = plan.map_err(issue)?;
        let start = plan.edits().next().ok_or("Empty hunk")?.from;
        committed(
            self.writer(side)
                .apply_change_set_with_outcome(
                    &plan,
                    SelectionSet::caret(start),
                    now,
                    EditOrigin::UserInput,
                    HistoryPolicy::Record(HistoryGroupKind::Isolated),
                )
                .map_err(issue)?,
        )?;
        self.index = id.get();
        self.undo.push(side);
        self.redo.clear();
        Ok(())
    }
    // The two documents own their edits. This journal only records dispatch order.
    pub fn history(&mut self, redo: bool) -> Result<(), String> {
        let Some(&side) = (if redo { &self.redo } else { &self.undo }).last() else {
            return Ok(());
        };
        let v = self.writer(side);
        committed(
            if redo {
                v.redo_with_outcome()
            } else {
                v.undo_with_outcome()
            }
            .map_err(issue)?,
        )?;
        if redo {
            self.redo.pop();
            self.undo.push(side);
        } else {
            self.undo.pop();
            self.redo.push(side);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Find {
    pub query: String,
    pub invalid: bool,
    pub worker: Option<SearchStepper>,
    pub outcome: Option<ScanOutcome>,
    pub active: Option<usize>,
    revision: u64,
}
impl Find {
    pub fn start(&mut self, view: &mut EditorView) {
        self.revision = view.revision();
        self.active = None;
        self.worker = None;
        self.invalid = false;
        view.search_mut().clear();
        if !self.query.is_empty() {
            let query = SearchQuery::regex(&self.query, SearchOptions::default());
            self.invalid = view.set_search_query(query.clone()).is_err();
            if !self.invalid {
                self.worker = SearchStepper::new(view.rope(), query).ok();
            }
        }
        self.outcome = None;
    }
    pub fn searching(&self) -> bool {
        self.worker.is_some() && self.outcome.is_none()
    }
    pub fn step(&mut self, view: &mut EditorView) {
        if self.revision != view.revision() {
            self.start(view);
        }
        if self.outcome.is_none()
            && let Some(worker) = &mut self.worker
            && let StepResult::Done(outcome) = worker.step(StepBudget::new(384, 24 * 1024, 120_000))
        {
            self.outcome = Some(outcome);
        }
    }
    pub fn hits(&self) -> &[SearchMatch] {
        self.worker.as_ref().map_or(&[], SearchStepper::matches)
    }
    pub fn jump(&mut self, view: &mut EditorView, cache: &mut TextLayoutCache, prev: bool) {
        let n = self.hits().len();
        if n == 0 || view.revision() != self.revision {
            return;
        }
        let i = match self.active {
            None if prev => n - 1,
            None => 0,
            Some(i) if prev => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        };
        self.active = Some(i);
        let m = self.hits()[i];
        reveal_line(view, view.rope().byte_to_line(m.start));
        reveal_line(view, view.rope().byte_to_line(m.end));
        view.set_selection(SelectionSet::single(SelectionRange::new(m.start, m.end)));
        view.search_mut().set_active_match(Some(m));
        view.ensure_primary_caret_visible(cache);
    }
}

// Open just the ancestors of the location, preserving unrelated collapsed scopes.
fn reveal_line(view: &mut EditorView, line: usize) {
    while view.viewport().folds().is_line_hidden(line) {
        let fold = view
            .viewport()
            .folds()
            .collapsed_ranges()
            .find(|r| r.start_line < line && line <= r.end_line);
        let Some(fold) = fold else { break };
        if !matches!(view.execute_command(CommandId::Unfold(fold), 0), Ok(true)) {
            break;
        }
    }
}

pub struct Scene {
    pub mode: Mode,
    pub store: SharedEditorStore,
    pub ai: Pane,
    pub stream: Stream,
    pub code: Pane,
    pub review: Review,
    pub find: Find,
    pub left: bool,
}
impl Scene {
    pub fn new() -> Self {
        let store = SharedEditorStore::default();
        let mut ai = Pane::new(&store, ROUTE, false, 11);
        let stream = Stream::new(&store, &mut ai.view, 1);
        let start = KERNEL
            .split_once("pub fn apply_change_set(")
            .map_or(0, |(before, _)| before.lines().count());
        let mut code = Pane::new(&store, KERNEL, false, start + 7);
        code.initial_line = Some(start + 2);
        let review = Review::new(&store);
        Self {
            mode: Mode::Ghost,
            store,
            ai,
            stream,
            code,
            review,
            find: Find::default(),
            left: false,
        }
    }
    pub fn active(&self) -> &Pane {
        match self.mode {
            Mode::Code => &self.code,
            Mode::Ghost => &self.ai,
            Mode::Split if self.left => &self.review.base,
            _ => &self.review.target,
        }
    }
    pub fn active_mut(&mut self) -> &mut Pane {
        match self.mode {
            Mode::Code => &mut self.code,
            Mode::Ghost => &mut self.ai,
            Mode::Split if self.left => &mut self.review.base,
            _ => &mut self.review.target,
        }
    }
    pub fn search_target(&mut self) -> (&mut Find, &mut EditorView) {
        (
            &mut self.find,
            match self.mode {
                Mode::Code => &mut self.code.view,
                Mode::Ghost => &mut self.ai.view,
                _ => &mut self.review.target.view,
            },
        )
    }
    pub fn resolve_ai(&mut self, action: GhostDiffAction, now: u64) -> Result<(), String> {
        self.stream.resolve(
            &mut self.store.borrow_mut(),
            self.ai.view.view_key(),
            action,
            now,
        )?;
        self.ai.view.synchronize();
        Ok(())
    }
    pub fn restart(&mut self) {
        self.stream.ghost.detach(&mut self.ai.view);
        self.stream = Stream::new(
            &self.store,
            &mut self.ai.view,
            self.stream.session.id().0 + 1,
        );
        self.ai.initial_line = Some(9);
    }
    pub fn select_at_line(&mut self, line: usize) {
        if self.mode == Mode::Ghost {
            let rope = self.ai.view.rope();
            let selected = self.stream.unresolved().find(|&id| {
                let range = self.stream.session.hunk(id).unwrap().anchor_range();
                (rope.byte_to_line(range.start)..=rope.byte_to_line(range.end)).contains(&line)
            });
            if selected.is_some() {
                self.stream.selected = selected;
            }
        } else if self.mode.review()
            && let Some(doc) = self.review.doc()
            && let Some(index) = doc.hunks().iter().position(|h| {
                if self.left {
                    h.base_lines.contains(&line)
                } else {
                    h.target_lines.contains(&line)
                }
            })
        {
            self.review.index = index;
        }
    }
    pub fn navigate(&mut self, prev: bool) {
        if self.mode == Mode::Ghost {
            let ids: Vec<_> = self.stream.unresolved().collect();
            if ids.is_empty() {
                return;
            }
            let i = ids
                .iter()
                .position(|&id| Some(id) == self.stream.selected)
                .unwrap_or_default();
            self.select_proposal(ids[cycle(i, ids.len(), prev)]);
        } else if self.mode.review() && self.review.count() > 0 {
            self.review.index = cycle(self.review.index, self.review.count(), prev);
            let h = &self.review.doc().unwrap().hunks()[self.review.index];
            let line = h.target_lines.start;
            let base = h.base_lines.start;
            reveal_line(&mut self.review.target.view, line);
            reveal_line(&mut self.review.base.view, base);
            self.review.leader = DiffPane::Right;
            self.review
                .target
                .view
                .scroll_line_to_viewport_y(line, 112.);
        }
    }
    pub fn select_proposal(&mut self, id: AiHunkId) {
        if let Some(h) = self.stream.session.hunk(id)
            && self.stream.unresolved().any(|key| key == id)
        {
            self.stream.selected = Some(id);
            let line = self.ai.view.rope().byte_to_line(h.anchor_range().start);
            reveal_line(&mut self.ai.view, line);
            self.ai.view.scroll_line_to_viewport_y(line, 80.);
        }
    }
}
fn cycle(i: usize, n: usize, prev: bool) -> usize {
    if prev { (i + n - 1) % n } else { (i + 1) % n }
}
