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
        cost.saturating_add((patch.target.stats.pages as usize).saturating_mul(1024))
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
        if commit.mapping.steps.is_empty() {
            return Ok(commit);
        }
        let before = self.selection.clone();
        let after = map_selection(&before, &commit.mapping, commit.state());
        match policy {
            HistoryPolicy::Record => self.record(&commit, before, after.clone()),
            HistoryPolicy::Skip => {
                let mut history = self.history.clone();
                // Reserve the entire validated transaction's IDs before replaying
                // any prefix. Reused subtrees retain their original page IDs.
                let mut high = commit.state().counters;
                for skip in &skipped {
                    for (stack, undo) in [(&mut history.undo, true), (&mut history.redo, false)] {
                        if rebase_one_step(stack, undo, skip, &mut high)? {
                            history.barriers = history.barriers.saturating_add(1);
                        }
                    }
                }
                Arc::make_mut(&mut commit.forward.target).counters = high;
                commit.inverse.patch.base = commit.forward.target.clone();
                self.history = history;
                self.history.trim();
            }
        }
        self.selection = after;
        self.state = commit.state().clone();
        Ok(commit)
    }
    fn record(
        &mut self,
        commit: &Commit,
        before: Option<DocSelection>,
        after: Option<DocSelection>,
    ) {
        self.history.redo.clear();
        let mut frame = Frame {
            commit: commit.clone(),
            before,
            after,
            charged: Vec::new(),
            charge: 0,
        };
        frame.charge = frame.bytes();
        self.history.undo.push_back(frame);
        self.history.trim()
    }
    /// Replace a selection as a single undo unit, preserving drag direction.
    pub fn replace_selection(
        &mut self,
        selection: DocSelection,
        slice: DocSlice,
    ) -> Result<Commit> {
        let commit = replace_selection(&self.state, &selection, slice)?;
        let after = commit.caret.map(|p| DocSelection::Text(p, p));
        if !commit.mapping.steps.is_empty() {
            self.record(&commit, Some(selection), after.clone());
        }
        self.selection = after;
        self.state = commit.state().clone();
        Ok(commit)
    }
    /// Restore one frame. Returns false at a barrier or empty stack.
    pub fn undo(&mut self) -> Result<bool> {
        self.travel(true)
    }
    /// Replay exact allocated identities.
    pub fn redo(&mut self) -> Result<bool> {
        self.travel(false)
    }
    fn travel(&mut self, undo: bool) -> Result<bool> {
        let (src, dst) = if undo {
            (&mut self.history.undo, &mut self.history.redo)
        } else {
            (&mut self.history.redo, &mut self.history.undo)
        };
        let Some(frame) = src.back() else {
            return Ok(false);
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
        Ok(true)
    }
}
fn map_selection(s: &Option<DocSelection>, m: &Mapping, target: &DocState) -> Option<DocSelection> {
    match s.as_ref()? {
        DocSelection::Text(a, b) => {
            let map = |p| target.visible_point(m.map(p, MapAssoc::After).point).ok();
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

// Commute two edits expressed on the same base. At shared endpoints, keep
// insertions outside the other replacement. Interior intersections conflict.
fn through(range: Range<usize>, d: &ChangeDesc) -> Result<Range<usize>> {
    let mut side = MapAssoc::After;
    for r in d.iter_changed_ranges() {
        if range.is_empty() && range.start == r.old_from {
            side = MapAssoc::Before;
        }
        if range.start < r.old_to && range.end > r.old_from
            || range.is_empty() && r.old_from == r.old_to && range.start == r.old_from
        {
            return Err(DocError::StalePatch);
        }
    }
    let start = d.map_pos(range.start, side);
    Ok(start..if range.is_empty() {
        start
    } else {
        d.map_pos(range.end, MapAssoc::Before)
    })
}
fn commute(step: &Step, d: &ChangeDesc) -> Result<Step> {
    match step {
        Step::ReplaceText(id, r, text) => {
            Ok(Step::ReplaceText(*id, through(r.clone(), d)?, text.clone()))
        }
        Step::ReplaceCodeText(id, c) => {
            let edits = c
                .edits()
                .map(|e| {
                    let r = through(e.from..e.to, d)?;
                    Ok(TextEdit::replace(r.start, r.end, e.insert))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(Step::ReplaceCodeText(
                *id,
                ChangeSet::from_edits(d.new_length(), edits).map_err(|_| InvalidBoundary)?,
            ))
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
fn transform_desc(d: &ChangeDesc, skip: &ChangeDesc) -> Result<ChangeDesc> {
    let specs = d
        .iter_changed_ranges()
        .map(|e| {
            let r = through(e.old_from..e.old_to, skip)?;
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
    if let Step::MoveSubtree(_, parent, index) = step
        && (near.child_count(*parent)? != far.child_count(*parent)?
            || near.child(*parent, *index) != far.child(*parent, *index)
            || *index > 0 && near.child(*parent, *index - 1) != far.child(*parent, *index - 1))
    {
        return Err(Schema);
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
                let skip = text_desc(step, d.length())?;
                let shifted = transform_desc(&d, &skip)?;
                *step = commute(step, &d)?;
                *desc = if undo { shifted.invert() } else { shifted };
            }
            StepMap::Text(..) => {}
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
    high: &mut Counters,
) -> Result<bool> {
    let mut incoming = skip.replay.clone();
    let mut near = skip.after.clone();
    let mut skip_map = skip.mapping.clone();
    let mut before = skip.before.clone();
    let mut inherited = std::collections::BTreeSet::new();
    for i in (0..stack.len()).rev() {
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
        before = far;
        let next = Arc::new(candidate.state);
        let (base, target, pre, post) = if undo {
            (next.clone(), near, &candidate.mapping, &skip_map)
        } else {
            (near, next.clone(), &skip_map, &candidate.mapping)
        };
        f.before = map_selection(&f.before, pre, &base);
        f.after = map_selection(&f.after, post, &target);
        f.commit.forward.base = base.clone();
        f.commit.forward.target = target.clone();
        f.commit.inverse.patch.base = target;
        f.commit.inverse.patch.target = base;
        f.charge = f.bytes();
        near = next;
        skip_map = candidate.mapping;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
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
