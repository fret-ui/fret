use super::*;
use std::collections::VecDeque;

/// How a transaction participates in local history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HistoryPolicy {
    /// Record one reversible frame.
    #[default]
    Record,
    /// Preserve the edit across local undo and redo, truncating at conflicts.
    Skip,
}
/// Dual bounds on retained transitions.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct HistoryLimits {
    /// Combined frame limit across both directions.
    pub max_entries: usize,
    /// Combined retained payload and index budget.
    pub max_retained_bytes: usize,
}
impl Default for HistoryLimits {
    fn default() -> Self {
        Self {
            max_entries: 128,
            max_retained_bytes: 64 * 1024 * 1024,
        }
    }
}
#[derive(Debug, Clone)]
struct Frame {
    commit: Commit,
    before: Option<DocSelection>,
    after: Option<DocSelection>,
    // Skipped payloads affect retention only, never patch generations.
    charged: Vec<RichBlockId>,
    charge: usize,
}
impl Frame {
    fn bytes(&self) -> usize {
        let patch = &self.commit.forward;
        let mut cost = size_of::<Self>() + size_of::<DocState>() * 2;
        cost = cost.saturating_add(self.charged.capacity() * size_of::<RichBlockId>());
        for &id in patch.touched.iter().chain(&self.charged) {
            let before = patch.base.blocks.get(id);
            if let Some(n) = before {
                cost = cost.saturating_add(n.retained_bytes());
            }
            if let Some(n) = patch.target.blocks.get(id)
                && !before.is_some_and(|old| Arc::ptr_eq(old, n))
            {
                cost = cost.saturating_add(n.retained_bytes());
            }
        }
        cost = cost.saturating_add(size_of_val(&*patch.touched));
        let joins = &self.commit.inverse.joins;
        cost = cost.saturating_add(joins.capacity() * size_of::<JoinBoundary>());
        for join in joins {
            cost = cost
                .saturating_add(join.target().subtree_bytes())
                .saturating_add(join.absorbed().subtree_bytes());
        }
        if let Some(d) = self.commit.row_changes() {
            cost = cost.saturating_add(d.retained_bytes());
        }
        let steps = &self.commit.mapping.steps;
        cost = cost.saturating_add(steps.capacity() * size_of::<StepMap>());
        for step in steps {
            cost = cost.saturating_add(match step {
                StepMap::Text(_, d) | StepMap::Convert(_, d) => d.retained_bytes(),
                StepMap::DeleteSubtree(_, ids, _) => size_of_val(&**ids) + 2 * size_of::<usize>(),
                StepMap::Wrap(_, page) | StepMap::Unwrap(_, page, _) => page.retained_bytes,
                _ => 0,
            });
        }
        for s in [&self.before, &self.after] {
            if let Some(DocSelection::Blocks(ids)) = s {
                cost = cost.saturating_add(ids.capacity() * size_of::<RichBlockId>())
            }
        }
        // Charge live page storage at both endpoints, conservatively counting
        // shared pages twice. Mutation counters also include discarded paths.
        cost.saturating_add(patch.base.root_page.page_bytes)
            .saturating_add(patch.target.root_page.page_bytes)
    }
}
/// Single undo and redo source for all blocks including embedded code.
#[derive(Debug, Default, Clone)]
pub struct RichHistory {
    undo: VecDeque<Frame>,
    redo: VecDeque<Frame>,
    limits: HistoryLimits,
    barriers: u64,
}
impl RichHistory {
    /// Undoable frame count.
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
    /// Redoable frame count.
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }
    /// Conflict barriers inserted since opening the document.
    pub fn barriers(&self) -> u64 {
        self.barriers
    }
    /// Conservative charge for retained frames, including shared payloads.
    pub fn retained_bytes(&self) -> usize {
        self.undo
            .iter()
            .chain(&self.redo)
            .fold(0usize, |n, f| n.saturating_add(f.charge))
    }
    fn trim(&mut self) {
        while self.undo.len() + self.redo.len() > self.limits.max_entries
            || self.retained_bytes() > self.limits.max_retained_bytes
        {
            if self.undo.len() >= self.redo.len() {
                self.undo.pop_front();
            } else {
                self.redo.pop_front();
            }
        }
    }
}
/// Authoritative document and monotone allocation lineage.
#[derive(Debug)]
pub struct RichDocument {
    state: Arc<DocState>,
    history: RichHistory,
    selection: Option<DocSelection>,
}
/// An exclusively borrowed, fully validated transaction. Dropping it aborts it.
#[must_use = "publish the prepared transaction or drop it to abort"]
#[derive(Debug)]
pub struct PreparedCommit<'a> {
    document: &'a mut RichDocument,
    frame: Frame,
    rebased: Option<RichHistory>,
}
impl PreparedCommit<'_> {
    /// Planned transition, including the immutable candidate root.
    pub fn commit(&self) -> &Commit {
        &self.frame.commit
    }
    /// Directed selection restored on undo.
    pub fn before(&self) -> Option<&DocSelection> {
        self.frame.before.as_ref()
    }
    /// Directed selection installed on publication and redo.
    pub fn after(&self) -> Option<&DocSelection> {
        self.frame.after.as_ref()
    }
    /// Install the validated root, selection and history together.
    pub fn publish(self) -> Commit {
        let Self {
            document,
            frame,
            rebased,
        } = self;
        document.selection = frame.after.clone();
        document.state = frame.commit.state().clone();
        if let Some(history) = rebased {
            document.history = history;
        } else if !frame.commit.mapping.steps.is_empty() {
            let commit = frame.commit.clone();
            document.history.redo.clear();
            document.history.undo.push_back(frame);
            document.history.trim();
            return commit;
        }
        frame.commit
    }
}
impl Commit {
    /// Map a directed selection onto visible stops in the candidate.
    pub fn map_selection(&self, before: &Option<DocSelection>) -> Option<DocSelection> {
        map_selection(before, &self.mapping, self.state(), MapAssoc::After)
    }
    /// Exact scalar-aligned UTF-8 edits in base and target coordinates, composed
    /// across sequential text steps. Invert the descriptor for undo.
    pub fn text_changes(&self, id: RichBlockId) -> Option<ChangeDesc> {
        use fret_editor_core::ChangeSpec;
        let mut changes = None::<ChangeDesc>;
        let mut joins = self.inverse.joins.iter();
        for step in self.mapping.steps() {
            let d = match step {
                StepMap::Text(block, d) if *block == id => d.clone(),
                StepMap::Join(block, _, cut, _) => {
                    let join = joins.next()?;
                    if *block != id {
                        continue;
                    }
                    ChangeDesc::from_edits(
                        *cut,
                        [ChangeSpec::replace(*cut, *cut, join.absorbed().end())],
                    )
                    .ok()?
                }
                StepMap::Split(block, cut, ..) if *block == id => {
                    let len = match &changes {
                        Some(prev) => prev.new_length(),
                        None => self.forward.base.block_by_id(id).ok()?.end(),
                    };
                    ChangeDesc::from_edits(len, [ChangeSpec::replace(*cut, len, 0)]).ok()?
                }
                _ => continue,
            };
            changes = Some(match changes {
                None => d,
                Some(prev) => prev.compose(&d).ok()?,
            });
        }
        changes
    }
}
impl RichDocument {
    /// Start a new document with default history limits.
    pub fn new(id: DocumentId, schema: DocumentSchema, blocks: Vec<Block>) -> Result<Self> {
        Ok(Self {
            state: DocState::new(id, schema, blocks)?,
            history: RichHistory::default(),
            selection: None,
        })
    }
    /// Change both retention bounds, evicting the farthest frames first.
    pub fn set_limits(&mut self, limits: HistoryLimits) {
        self.history.limits = limits;
        self.history.trim()
    }
    /// Immutable snapshot in constant time.
    pub fn snapshot(&self) -> Arc<DocState> {
        self.state.clone()
    }
    /// Borrow the live state.
    pub fn state(&self) -> &DocState {
        &self.state
    }
    /// Current history statistics.
    pub fn history(&self) -> &RichHistory {
        &self.history
    }
    /// Directed selection restored by history.
    pub fn selection(&self) -> Option<&DocSelection> {
        self.selection.as_ref()
    }
    /// Apply a single recorded step.
    pub fn apply(&mut self, step: Step) -> Result<Commit> {
        self.transact([step], HistoryPolicy::Record)
    }
    /// Publish all steps or discard the entire candidate on error.
    pub fn transact(
        &mut self,
        steps: impl IntoIterator<Item = Step>,
        policy: HistoryPolicy,
    ) -> Result<Commit> {
        let before = self.selection.clone();
        self.transact_with_selection(steps, policy, before.clone(), |c| {
            Ok(c.map_selection(&before))
        })
    }
    /// Record explicit directed endpoints, resolving the final selection against the planned root.
    pub fn transact_with_selection(
        &mut self,
        steps: impl IntoIterator<Item = Step>,
        policy: HistoryPolicy,
        before: Option<DocSelection>,
        after: impl FnOnce(&Commit) -> Result<Option<DocSelection>>,
    ) -> Result<Commit> {
        Ok(self
            .prepare_transact_with_selection(steps, policy, before, after)?
            .publish())
    }
    /// Prepare steps and all history rebases without publishing any state.
    pub fn prepare_transact_with_selection(
        &mut self,
        steps: impl IntoIterator<Item = Step>,
        policy: HistoryPolicy,
        before: Option<DocSelection>,
        after: impl FnOnce(&Commit) -> Result<Option<DocSelection>>,
    ) -> Result<PreparedCommit<'_>> {
        self.prepare_steps(steps, policy, MapAssoc::After, before, after)
    }
    /// Apply an external batch with the same endpoint association for the
    /// visible selection and every transported undo and redo frame.
    pub fn apply_external_steps(
        &mut self,
        steps: impl IntoIterator<Item = Step>,
        before: Option<DocSelection>,
        assoc: MapAssoc,
    ) -> Result<Commit> {
        Ok(self
            .prepare_steps(steps, HistoryPolicy::Skip, assoc, before.clone(), |c| {
                Ok(map_selection(&before, c.mapping(), c.state(), assoc))
            })?
            .publish())
    }
    fn prepare_steps(
        &mut self,
        steps: impl IntoIterator<Item = Step>,
        policy: HistoryPolicy,
        assoc: MapAssoc,
        before: Option<DocSelection>,
        after: impl FnOnce(&Commit) -> Result<Option<DocSelection>>,
    ) -> Result<PreparedCommit<'_>> {
        let mut c = Candidate::new(&self.state);
        let mut skipped = vec![];
        for step in steps {
            if policy == HistoryPolicy::Record {
                c.step(step)?;
                continue;
            }
            let before = skipped
                .last()
                .map_or_else(|| self.snapshot(), |s: &SkippedStep| s.after.clone());
            let first = c.mapping.steps.len();
            let replay = Replay::materialize(&mut c, step)?;
            if c.mapping.steps.len() == first {
                continue;
            }
            c.state.version = Arc::new(());
            // A column edit or root replacement can emit multiple maps.
            let mut mapping = Mapping::default();
            mapping.steps.extend_from_slice(&c.mapping.steps[first..]);
            skipped.push(SkippedStep {
                replay,
                before,
                after: Arc::new(c.state.clone()),
                mapping,
            });
        }
        let mut commit = c.finish(self.snapshot(), None);
        let rebased = if policy == HistoryPolicy::Skip && !commit.mapping.steps.is_empty() {
            let mut history = self.history.clone();
            // Reserve the entire validated transaction's IDs before replaying
            // any prefix. Reused subtrees retain their original page IDs.
            let mut high = commit.state().counters;
            for (stack, undo) in [(&mut history.undo, true), (&mut history.redo, false)] {
                // Adjacent frames share a boundary. Accumulate each transported
                // batch by distance from the live state, even if a conflict
                // removes the far end of the stack. Snap only in final roots.
                let mut boundaries = vec![Mapping::default(); stack.len()];
                for skip in &skipped {
                    if rebase_one_step(stack, undo, skip, &mut boundaries, &mut high)? {
                        history.barriers = history.barriers.saturating_add(1);
                    }
                }
                let mut near = commit.mapping();
                for (frame, far) in stack.iter_mut().rev().zip(&boundaries) {
                    let (pre, post) = if undo { (far, near) } else { (near, far) };
                    let patch = &frame.commit.forward;
                    frame.before = map_selection(&frame.before, pre, &patch.base, assoc);
                    frame.after = map_selection(&frame.after, post, &patch.target, assoc);
                    let landing = |p| patch.target.visible_point(post.map(p, assoc).point);
                    frame.commit.caret = frame.commit.caret.map(landing).transpose()?;
                    let step_count = frame.commit.mapping.steps.len();
                    for idx in 0..step_count {
                        let gap_block = match &frame.commit.mapping.steps[idx] {
                            StepMap::DeleteSubtree(_, _, gap) | StepMap::Unwrap(_, _, gap) => {
                                Some(gap.block)
                            }
                            _ => None,
                        };
                        let Some(block) = gap_block else {
                            continue;
                        };
                        // If a later step in this frame modifies the fallback block,
                        // keep the fallback in intermediate coordinates so the frame
                        // suffix continues mapping it onward accurately.
                        let altered_later =
                            frame.commit.mapping.steps[idx + 1..]
                                .iter()
                                .any(|later| match later {
                                    StepMap::Text(id, _)
                                    | StepMap::Convert(id, _)
                                    | StepMap::Split(id, _, _, _)
                                    | StepMap::Unwrap(id, _, _) => *id == block,
                                    StepMap::DeleteSubtree(id, removed, _) => {
                                        *id == block || removed.contains(&block)
                                    }
                                    StepMap::Join(a, b, _, _) => *a == block || *b == block,
                                    _ => false,
                                });
                        if altered_later {
                            continue;
                        }
                        if let StepMap::DeleteSubtree(_, _, gap) | StepMap::Unwrap(_, _, gap) =
                            &mut frame.commit.mapping.steps[idx]
                        {
                            let mapped = post.map(*gap, assoc).point;
                            if patch.target.blocks.get(mapped.block).is_some() {
                                *gap = patch.target.visible_point(mapped)?;
                            }
                        }
                    }
                    frame.charge = frame.bytes();
                    near = far;
                }
            }
            Arc::make_mut(&mut commit.forward.target).counters = high;
            commit.inverse.patch.base = commit.forward.target.clone();
            history.trim();
            Some(history)
        } else {
            None
        };
        self.prepare(commit, before, after, rebased)
    }
    fn prepare(
        &mut self,
        commit: Commit,
        before: Option<DocSelection>,
        resolve: impl FnOnce(&Commit) -> Result<Option<DocSelection>>,
        rebased: Option<RichHistory>,
    ) -> Result<PreparedCommit<'_>> {
        let after = resolve(&commit)?;
        for (state, selection) in [(&self.state, &before), (commit.state(), &after)] {
            match selection {
                Some(DocSelection::Text(a, b)) => {
                    for p in [a, b] {
                        state.native_text().offsets(*p)?;
                    }
                }
                Some(DocSelection::Blocks(ids)) => {
                    for id in ids {
                        state.block_by_id(*id)?;
                    }
                }
                None => {}
            }
        }
        let mut frame = Frame {
            commit,
            before,
            after,
            charged: vec![],
            charge: 0,
        };
        if rebased.is_none() {
            frame.charge = frame.bytes();
        }
        Ok(PreparedCommit {
            document: self,
            frame,
            rebased,
        })
    }
    /// Replace a selection as a single undo unit, preserving drag direction.
    pub fn replace_selection(
        &mut self,
        selection: DocSelection,
        slice: DocSlice,
    ) -> Result<Commit> {
        self.replace_selection_with_selection(selection.clone(), slice, Some(selection), |c| {
            Ok(c.caret.map(|p| DocSelection::Text(p, p)))
        })
    }
    /// Replace a target independent of the actual directed selection.
    pub fn replace_selection_with_selection(
        &mut self,
        target: DocSelection,
        slice: DocSlice,
        before: Option<DocSelection>,
        after: impl FnOnce(&Commit) -> Result<Option<DocSelection>>,
    ) -> Result<Commit> {
        Ok(self
            .prepare_replace_selection_with_selection(target, slice, before, after)?
            .publish())
    }
    /// Prepare one replacement and its exact undo and redo selections.
    pub fn prepare_replace_selection_with_selection(
        &mut self,
        target: DocSelection,
        slice: DocSlice,
        before: Option<DocSelection>,
        after: impl FnOnce(&Commit) -> Result<Option<DocSelection>>,
    ) -> Result<PreparedCommit<'_>> {
        let commit = replace_selection(&self.state, &target, slice)?;
        self.prepare(commit, before, after, None)
    }
    /// Delete both sides of a directed selection in one unpublished candidate.
    /// The surviving endpoints must remain legal stops without snapping.
    pub fn prepare_delete_surrounding(
        &mut self,
        [a, b]: [DocPoint; 2],
        left: DocPoint,
        right: DocPoint,
    ) -> Result<PreparedCommit<'_>> {
        let native = self.state.native_text();
        let (lo, hi) = if native.offsets(a)? <= native.offsets(b)? {
            (a, b)
        } else {
            (b, a)
        };
        if native.offsets(left)? > native.offsets(lo)?
            || native.offsets(right)? < native.offsets(hi)?
        {
            return Err(InvalidBoundary);
        }
        let mut candidate = Candidate::new(&self.state);
        if left.block == right.block && !self.state.block_by_id(left.block)?.kind().atomic() {
            let node = self.state.block_by_id(left.block)?;
            let edits = [(left, lo), (hi, right)]
                .into_iter()
                .filter(|(l, r)| l != r)
                .map(|(l, r)| TextEdit::replace(l.offset, r.offset, ""));
            let changes = ChangeSet::from_edits(node.end(), edits).map_err(|_| InvalidBoundary)?;
            if node.code().is_some() {
                candidate.step(Step::ReplaceCodeText(left.block, changes))?;
            } else {
                candidate.delete_inline_ranges(left.block, &changes)?;
            }
        } else {
            for (start, end) in [(hi, right), (left, lo)] {
                if start != end {
                    candidate.replace(&DocSelection::Text(start, end), DocSlice::text(""))?;
                }
            }
        }
        let commit = candidate.finish(self.snapshot(), None);
        self.prepare(
            commit,
            Some(DocSelection::Text(a, b)),
            |c| {
                let map = |p| c.mapping.map(p, MapAssoc::Before).point;
                Ok(Some(DocSelection::Text(map(a), map(b))))
            },
            None,
        )
    }
    /// Restore one frame. Returns false at a barrier or empty stack.
    pub fn undo(&mut self) -> Result<bool> {
        self.undo_commit().map(|c| c.is_some())
    }
    /// Replay exact allocated identities.
    pub fn redo(&mut self) -> Result<bool> {
        self.redo_commit().map(|c| c.is_some())
    }
    /// Undo and borrow the original forward transition for inverse synchronization.
    pub fn undo_commit(&mut self) -> Result<Option<&Commit>> {
        self.travel(true)
    }
    /// Redo and borrow the replayed forward transition.
    pub fn redo_commit(&mut self) -> Result<Option<&Commit>> {
        self.travel(false)
    }
    fn travel(&mut self, undo: bool) -> Result<Option<&Commit>> {
        let (src, dst) = if undo {
            (&mut self.history.undo, &mut self.history.redo)
        } else {
            (&mut self.history.redo, &mut self.history.undo)
        };
        let Some(frame) = src.back() else {
            return Ok(None);
        };
        let patch = if undo {
            &frame.commit.inverse.patch
        } else {
            &frame.commit.forward
        };
        let next = patch.apply(&self.state)?;
        self.selection = if undo {
            frame.before.clone()
        } else {
            frame.after.clone()
        };
        self.state = next;
        dst.push_back(src.pop_back().unwrap());
        Ok(dst.back().map(|f| &f.commit))
    }
}
fn map_selection(
    s: &Option<DocSelection>,
    m: &Mapping,
    target: &DocState,
    assoc: MapAssoc,
) -> Option<DocSelection> {
    match s.as_ref()? {
        DocSelection::Text(a, b) => {
            let map = |p| target.visible_point(m.map(p, assoc).point).ok();
            Some(DocSelection::Text(map(*a)?, map(*b)?))
        }
        DocSelection::Blocks(ids) => {
            let mut selected: std::collections::HashSet<_> = ids.iter().copied().collect();
            for step in m.steps() {
                match step {
                    StepMap::DeleteSubtree(root, subtree, _) => {
                        selected.remove(root);
                        for id in subtree.iter() {
                            selected.remove(id);
                        }
                    }
                    StepMap::Unwrap(id, ..) | StepMap::Join(_, id, ..) => {
                        selected.remove(id);
                    }
                    _ => {}
                }
            }
            let ids: Vec<_> = ids
                .iter()
                .copied()
                .filter(|&id| selected.remove(&id) && target.blocks.get(id).is_some())
                .collect();
            (!ids.is_empty()).then_some(DocSelection::Blocks(ids))
        }
    }
}

fn through(
    range: Range<usize>,
    d: &ChangeDesc,
    shared_gap: Option<MapAssoc>,
) -> Result<Range<usize>> {
    d.map_disjoint(range, shared_gap)
        .map_err(|_| DocError::StalePatch)
}
impl Step {
    /// Rebase one queued text step over a committed edit on the same block.
    /// Returns the step and the corresponding descriptor for the next step's
    /// input. At a shared gap, committed insertions precede queued insertions.
    pub fn rebase_text(&self, d: &ChangeDesc) -> Result<(Self, ChangeDesc)> {
        commute(self, d, true)
    }
}
fn commute(step: &Step, d: &ChangeDesc, ordered: bool) -> Result<(Step, ChangeDesc)> {
    let original = text_desc(step, d.length())?;
    if original.length() != d.length() {
        return Err(DocError::StalePatch);
    }
    let shifted = transform_desc(d, &original, ordered.then_some(MapAssoc::Before))?;
    let gap = ordered.then_some(MapAssoc::After);
    match step {
        Step::ReplaceText(id, r, text) => Ok((
            Step::ReplaceText(*id, through(r.clone(), d, gap)?, text.clone()),
            shifted,
        )),
        Step::ReplaceCodeText(id, c) => {
            let changes = c.remap_over(d, gap).map_err(|_| DocError::StalePatch)?;
            Ok((Step::ReplaceCodeText(*id, changes), shifted))
        }
        _ => Err(DocError::StalePatch),
    }
}
fn text_desc(step: &Step, len: usize) -> Result<ChangeDesc> {
    match step {
        Step::ReplaceCodeText(_, c) => Ok(c.desc().clone()),
        Step::ReplaceText(_, r, text) => ChangeDesc::from_edits(
            len,
            [fret_editor_core::ChangeSpec::replace(
                r.start,
                r.end,
                text.len(),
            )],
        )
        .map_err(|_| InvalidBoundary),
        _ => Err(Schema),
    }
}
fn transform_desc(
    d: &ChangeDesc,
    skip: &ChangeDesc,
    shared_gap: Option<MapAssoc>,
) -> Result<ChangeDesc> {
    let specs = d
        .iter_changed_ranges()
        .map(|e| {
            let r = through(e.old_from..e.old_to, skip, shared_gap)?;
            Ok(fret_editor_core::ChangeSpec::replace(
                r.start,
                r.end,
                e.new_to - e.new_from,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    ChangeDesc::from_edits(skip.new_length(), specs).map_err(|_| InvalidBoundary)
}
// A numeric cut survives only while both of its neighbours still delimit a
// single gap in the same child list. This includes the start and end sentinels.
fn transport_gap(near: &DocState, far: &DocState, owner: ParentId, index: usize) -> Result<usize> {
    let right = near.child(owner, index);
    let left = index.checked_sub(1).and_then(|i| near.child(owner, i));
    let mapped = if let Some(id) = right {
        far.sibling_index(id)?
    } else {
        far.child_count(owner)?
    };
    if far.child(owner, mapped) != right
        || mapped.checked_sub(1).and_then(|i| far.child(owner, i)) != left
    {
        return Err(Schema);
    }
    Ok(mapped)
}
fn same_header(a: &BlockNode, b: &BlockNode) -> bool {
    a.kind() == b.kind()
        && a.attrs() == b.attrs()
        && match (&a.body, &b.body) {
            (Body::Inline(a), Body::Inline(b)) => Arc::ptr_eq(a, b) || a.text() == b.text(),
            (Body::Code(a), Body::Code(b)) => a == b,
            _ => false,
        }
}
fn transport(
    step: &mut Step,
    patch: &AtomicPatch,
    mapping: &mut Mapping,
    undo: bool,
) -> Result<()> {
    let (near, far) = if undo {
        (&patch.target, &patch.base)
    } else {
        (&patch.base, &patch.target)
    };
    if let Step::MoveSubtree(_, parent, index) = step {
        if near.child_count(*parent)? != far.child_count(*parent)?
            || near.child(*parent, *index) != far.child(*parent, *index)
            || *index > 0 && near.child(*parent, *index - 1) != far.child(*parent, *index - 1)
        {
            return Err(Schema);
        }
        if let ParentId::Block(owner) = *parent
            && mapping.steps.iter().any(|s| match s {
                StepMap::Split(a, _, b, _) | StepMap::Join(a, b, _, _) => {
                    *a == owner || *b == owner
                }
                _ => false,
            })
        {
            return Err(Schema);
        }
    }
    let id = match step {
        Step::InsertBlock(..)
        | Step::AddMark(..)
        | Step::RemoveMark(..)
        | Step::ConvertBlock(..) => unreachable!("materialized replay"),
        Step::ReplaceText(id, ..)
        | Step::ReplaceCodeText(id, ..)
        | Step::TableStructurePatch(id, ..) => *id,
        Step::DeleteBlock(id)
        | Step::MoveSubtree(id, ..)
        | Step::UnwrapContainer(id)
        | Step::SplitBlock(id, ..) => {
            let id = *id;
            let parent = near.parent_of(id)?;
            if far.parent_of(id)? != parent
                || near.sibling_index(id)? != far.sibling_index(id)?
                || near.child_count(parent)? != far.child_count(parent)?
            {
                return Err(Schema);
            }
            if let Step::SplitBlock(_, _, cut) = step {
                if patch.touched.binary_search(&id).is_ok()
                    || !same_header(near.block_by_id(id)?, far.block_by_id(id)?)
                {
                    return Err(Schema);
                }
                *cut = transport_gap(near, far, ParentId::Block(id), *cut)?;
                return Ok(());
            }
            id
        }
        Step::JoinBlock(a, b) => {
            for id in [*a, *b] {
                if patch.touched.binary_search(&id).is_ok()
                    || !Arc::ptr_eq(
                        near.blocks.get(id).ok_or(MissingBlock)?,
                        far.blocks.get(id).ok_or(MissingBlock)?,
                    )
                {
                    return Err(Schema);
                }
            }
            if far.parent_of(*a)? != far.parent_of(*b)?
                || far.sibling_index(*a)?.checked_add(1) != Some(far.sibling_index(*b)?)
            {
                return Err(Schema);
            }
            return Ok(());
        }
        Step::WrapInContainer(p, r, _) => {
            if near.child_count(*p)? != far.child_count(*p)?
                || r.clone().any(|i| near.child(*p, i) != far.child(*p, i))
            {
                return Err(Schema);
            }
            return Ok(());
        }
    };
    if patch.touched.binary_search(&id).is_err() {
        if matches!(
            step,
            Step::DeleteBlock(..) | Step::TableStructurePatch(..) | Step::UnwrapContainer(..)
        ) && !Arc::ptr_eq(
            near.blocks.get(id).ok_or(MissingBlock)?,
            far.blocks.get(id).ok_or(MissingBlock)?,
        ) {
            return Err(Schema);
        }
        return Ok(());
    }
    if !matches!(step, Step::ReplaceText(..) | Step::ReplaceCodeText(..)) {
        return Err(Schema);
    }
    let mut found = false;
    for i in 0..mapping.steps.len() {
        let idx = if undo { mapping.steps.len() - 1 - i } else { i };
        match &mut mapping.steps[idx] {
            StepMap::Text(block, desc) if *block == id => {
                found = true;
                let d = if undo { desc.invert() } else { desc.clone() };
                let shifted;
                (*step, shifted) = commute(step, &d, false)?;
                *desc = if undo { shifted.invert() } else { shifted };
            }
            StepMap::Mark(block, range, length) if *block == id => {
                let edit = text_desc(step, *length)?;
                *range = through(range.clone(), &edit, None)?;
                *length = edit.new_length();
                found = true;
            }
            StepMap::Convert(block, _) if *block != id => {}
            StepMap::Text(..) | StepMap::Mark(..) => {}
            _ => return Err(Schema),
        }
    }
    if !found {
        return Err(Schema);
    }
    Ok(())
}
// Retain the original input only for operations that may need to be
// transformed. Insertions and non-commuting content edits use the published
// record and the single-step mapping as their complete replay description.
#[derive(Clone)]
enum Replay {
    Insert,
    Content(RichBlockId),
    Edit(Arc<Step>),
}
impl Replay {
    fn materialize(candidate: &mut Candidate, step: Step) -> Result<Self> {
        let replay = match &step {
            Step::InsertBlock(..) => Self::Insert,
            Step::AddMark(id, ..) | Step::RemoveMark(id, ..) | Step::ConvertBlock(id, ..) => {
                Self::Content(*id)
            }
            Step::ReplaceCodeText(id, change) => {
                candidate.run_code(*id, change, true)?;
                return Ok(Self::Edit(Arc::new(step)));
            }
            _ => Self::Edit(Arc::new(step.clone())),
        };
        candidate.step(step)?;
        Ok(replay)
    }
    fn across(
        &mut self,
        candidate: &mut Candidate,
        frame: &mut Commit,
        undo: bool,
        near: &DocState,
        skip_map: &Mapping,
    ) -> Result<()> {
        let patch = &frame.forward;
        let original = if undo { &patch.target } else { &patch.base };
        let shared = |id| near.blocks.get(id).cloned().ok_or(MissingBlock);
        let id = match self {
            Self::Insert => {
                let [StepMap::InsertSubtree(id, parent, index)] = skip_map.steps() else {
                    return Err(Schema);
                };
                if let ParentId::Block(owner) = *parent
                    && frame.mapping.steps.iter().any(|step| match step {
                        StepMap::Split(a, _, b, _) | StepMap::Join(a, b, _, _) => {
                            *a == owner || *b == owner
                        }
                        _ => false,
                    })
                {
                    return Err(Schema);
                }
                let slot = transport_gap(original, &candidate.state, *parent, *index)?;
                return candidate.replay_insert(shared(*id)?, *parent, slot);
            }
            Self::Content(id) => *id,
            Self::Edit(step) => {
                if let Step::ReplaceText(id, ..) | Step::ReplaceCodeText(id, ..) = step.as_ref()
                    && patch.touched.binary_search(id).is_err()
                {
                    return candidate.replay_content(shared(*id)?, skip_map);
                }
                transport(Arc::make_mut(step), patch, &mut frame.mapping, undo)?;
                return match step.as_ref() {
                    Step::ReplaceCodeText(id, c) => candidate.run_code(*id, c, false),
                    edit => candidate.run(edit.clone(), false),
                };
            }
        };
        if patch.touched.binary_search(&id).is_ok() {
            return Err(Schema);
        }
        candidate.replay_content(shared(id)?, skip_map)
    }
}
struct SkippedStep {
    replay: Replay,
    before: Arc<DocState>,
    after: Arc<DocState>,
    mapping: Mapping,
}

// At each frame the incoming edit starts at the near endpoint. Transport it
// to the opposite endpoint, then pass that transported edit to the next frame.
fn rebase_one_step(
    stack: &mut VecDeque<Frame>,
    undo: bool,
    skip: &SkippedStep,
    boundaries: &mut [Mapping],
    high: &mut Counters,
) -> Result<bool> {
    let mut incoming = skip.replay.clone();
    let mut near = skip.after.clone();
    let mut skip_map = skip.mapping.clone();
    let mut before = skip.before.clone();
    let mut inherited = std::collections::BTreeSet::new();
    for (i, boundary) in (0..stack.len()).rev().zip(boundaries) {
        let f = &mut stack[i];
        let patch = &f.commit.forward;
        let (old_near, far) = if undo {
            (patch.target.clone(), patch.base.clone())
        } else {
            (patch.base.clone(), patch.target.clone())
        };
        let mut candidate = Candidate::new(&far);
        candidate.state.counters = *high;
        candidate.state.counters.next_block_id = if matches!(incoming, Replay::Insert) {
            skip.after.counters.next_block_id
        } else {
            skip.before.counters.next_block_id
        };
        let result = incoming.across(&mut candidate, &mut f.commit, undo, &near, &skip_map);
        let patch = &f.commit.forward;
        if result == Err(CapacityExhausted) {
            return Err(CapacityExhausted);
        }
        if result.is_err()
            || candidate.state.counters.next_block_id != skip.after.counters.next_block_id
        {
            stack.drain(..=i);
            return Ok(true);
        }
        high.next_page_id = candidate.state.counters.next_page_id;
        high.next_content_stamp = candidate.state.counters.next_content_stamp;
        candidate.state.counters = *high;
        // Carry earlier undo generations across disjoint frames even when
        // their original roots were pointer-equal.
        before.blocks.changed_stamps(&old_near.blocks, |id, _| {
            inherited.insert(id);
            Ok(())
        })?;
        f.charged.extend(
            candidate
                .touched
                .iter()
                .copied()
                .filter(|id| patch.touched.binary_search(id).is_err()),
        );
        f.charged.sort_unstable();
        f.charged.dedup();
        inherited.extend(candidate.touched.iter().copied());
        inherited.retain(|id| {
            patch.touched.binary_search(id).is_err() && candidate.state.blocks.get(*id).is_some()
        });
        for &id in &inherited {
            let stamp = near.block_by_id(id)?.content_stamp();
            let n = candidate.state.block_by_id(id)?;
            if n.content_stamp() != stamp {
                let mut node = n.clone();
                node.content_stamp = stamp;
                candidate.state.update(node)?;
            }
        }
        // Rebase the sparse row transform along the same two boundaries even
        // when `f.commit.rows` started as `None` (e.g. toggling an empty
        // `Toggle` that later receives a skipped child insertion).
        let structural = |steps: &[StepMap]| {
            steps
                .iter()
                .any(|s| !matches!(s, StepMap::Text(..) | StepMap::Mark(..)))
        };
        if f.commit.rows.is_some()
            || structural(skip_map.steps())
            || structural(candidate.mapping.steps())
        {
            let near_delta = row_delta(&before, &near, skip_map.steps())?;
            let far_delta = row_delta(&far, &candidate.state, candidate.mapping.steps())?;
            if f.commit.rows.is_some() || near_delta != far_delta {
                let (base, target) = if undo {
                    (far_delta, near_delta)
                } else {
                    (near_delta, far_delta)
                };
                if let Some(d) = base {
                    let mut rows = Some(d.invert());
                    compose_rows(&mut rows, f.commit.rows.take())?;
                    f.commit.rows = rows;
                }
                compose_rows(&mut f.commit.rows, target)?;
                if f.commit.rows.as_ref().is_some_and(ChangeDesc::is_empty) {
                    f.commit.rows = None;
                }
            }
        }
        before = far;
        let next = Arc::new(candidate.state);
        boundary.steps.extend_from_slice(candidate.mapping.steps());
        let (base, target) = if undo {
            (next.clone(), near)
        } else {
            (near, next.clone())
        };
        f.commit.forward.base = base.clone();
        f.commit.forward.target = target.clone();
        f.commit.inverse.patch.base = target;
        f.commit.inverse.patch.target = base;
        near = next;
        skip_map = candidate.mapping;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_charge_ignores_discarded_paths_and_trims_at_the_exact_limit() {
        let mut d = RichDocument::new(
            DocumentId(NonZeroU64::MIN),
            Default::default(),
            vec![Block::default(); 64],
        )
        .unwrap();
        let id = d.state.root_ids()[0];
        d.transact(
            (0..100).map(|_| Step::text(id, 0..0, "x")),
            HistoryPolicy::Record,
        )
        .unwrap();
        assert!(d.state.stats.pages >= 200);
        let cost = d.history.retained_bytes();
        let mut frame = d.history.undo[0].clone();
        let before = frame.bytes();
        Arc::make_mut(&mut frame.commit.forward.target).stats = MutationStats::default();
        assert_eq!(frame.bytes(), before);
        let mut limits = HistoryLimits {
            max_retained_bytes: cost,
            ..HistoryLimits::default()
        };
        d.set_limits(limits);
        assert!(d.undo().unwrap());
        assert_eq!(d.history.retained_bytes(), cost);
        limits.max_retained_bytes -= 1;
        d.set_limits(limits);
        assert_eq!(d.history.retained_bytes(), 0);
        assert!(!d.redo().unwrap());
    }
    #[test]
    fn retained_records_have_shared_identity_and_distinct_charge_sets() {
        let mut d = RichDocument::new(
            DocumentId(NonZeroU64::MIN),
            DocumentSchema::default(),
            vec![Block::default()],
        )
        .unwrap();
        let a = d.state.child(ParentId::Root, 0).unwrap();
        for _ in 0..2 {
            d.apply(Step::text(a, 0..0, "a")).unwrap();
        }
        d.undo().unwrap();
        d.transact(
            [Step::insert(ParentId::Root, 1, Block::default())],
            HistoryPolicy::Skip,
        )
        .unwrap();
        let b = d.state.child(ParentId::Root, 1).unwrap();
        d.transact(
            [Step::text(b, 0..0, "one"), Step::text(b, 0..0, "two")],
            HistoryPolicy::Skip,
        )
        .unwrap();
        let published = d.state.blocks.get(b).unwrap();
        for frame in d.history.undo.iter().chain(&d.history.redo) {
            let patch = &frame.commit.forward;
            assert_eq!(frame.charged, [b]);
            assert_eq!(&*patch.touched, &[a]);
            for endpoint in [&patch.base, &patch.target] {
                assert!(Arc::ptr_eq(published, endpoint.blocks.get(b).unwrap()));
            }
        }
    }
    #[test]
    fn ancestor_path_copies_share_kind_payloads_across_skip_and_both_stacks() {
        let callout = Block::new(
            BlockKind::Callout {
                tone: "info".into(),
                icon: "x".repeat(256 * 1024),
            },
            "note",
        )
        .with_children(vec![Block::new(BlockKind::Paragraph, "child")]);
        let mut d = RichDocument::new(
            DocumentId(NonZeroU64::MIN),
            DocumentSchema::default(),
            vec![Block::new(BlockKind::Paragraph, "a"), callout],
        )
        .unwrap();
        let a = d.state.child(ParentId::Root, 0).unwrap();
        let c = d.state.child(ParentId::Root, 1).unwrap();
        let existing_child = d.state.child(ParentId::Block(c), 0).unwrap();
        let original_kind = d.state.blocks.get(c).unwrap().kind.clone();
        d.apply(Step::text(a, 0..0, "1")).unwrap();
        d.apply(Step::text(a, 0..0, "2")).unwrap();
        d.undo().unwrap();
        assert_eq!(d.history.undo_len(), 1);
        assert_eq!(d.history.redo_len(), 1);

        d.transact(
            [
                Step::insert(ParentId::Block(c), 0, Block::new(BlockKind::Paragraph, "")),
                Step::text(existing_child, 0..0, "!"),
            ],
            HistoryPolicy::Skip,
        )
        .unwrap();
        assert!(Arc::ptr_eq(
            &original_kind,
            &d.state.blocks.get(c).unwrap().kind
        ));
        for frame in d.history.undo.iter().chain(&d.history.redo) {
            let patch = &frame.commit.forward;
            assert_eq!(&*patch.touched, &[a]);
            for endpoint in [&patch.base, &patch.target] {
                assert!(Arc::ptr_eq(
                    &original_kind,
                    &endpoint.blocks.get(c).unwrap().kind
                ));
            }
        }
        assert!(d.undo().unwrap());
        assert!(Arc::ptr_eq(
            &original_kind,
            &d.state.blocks.get(c).unwrap().kind
        ));
        assert!(d.redo().unwrap());
        assert!(d.redo().unwrap());
        assert!(Arc::ptr_eq(
            &original_kind,
            &d.state.blocks.get(c).unwrap().kind
        ));
    }
    #[test]
    fn capacity_errors_keep_both_roots_and_history_unpublished() {
        for field in 0..4 {
            let mut d = RichDocument::new(
                DocumentId(NonZeroU64::MIN),
                DocumentSchema::default(),
                vec![],
            )
            .unwrap();
            let state = Arc::make_mut(&mut d.state);
            let counter = match field {
                0 => &mut state.counters.next_block_id,
                1 => &mut state.counters.next_page_id,
                2 => &mut state.counters.next_content_stamp,
                _ => &mut state.revision,
            };
            *counter = u64::MAX;
            let old = d.snapshot();
            assert_eq!(
                d.apply(Step::insert(ParentId::Root, 0, Block::default()))
                    .unwrap_err(),
                CapacityExhausted
            );
            assert!(Arc::ptr_eq(&old, &d.state));
            assert_eq!(d.history().undo_len(), 0);
        }
        let mut d = RichDocument::new(
            DocumentId(NonZeroU64::MIN),
            DocumentSchema::default(),
            vec![],
        )
        .unwrap();
        let id = d.state.child(ParentId::Root, 0).unwrap();
        d.apply(Step::text(id, 0..0, "abc")).unwrap();
        Arc::make_mut(&mut d.state).counters.next_content_stamp = u64::MAX;
        let old = d.snapshot();
        assert_eq!(d.undo(), Err(CapacityExhausted));
        assert!(Arc::ptr_eq(&old, &d.state));
        assert_eq!(d.history().undo_len(), 1);
    }
}
