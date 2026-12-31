use super::*;
mod rows;
mod table;
pub(crate) use rows::{compose_rows, row_delta};
pub use table::TableMutation;

/// Atomic document operation. All byte ranges refer to the current step's input.
#[derive(Debug, Clone)]
pub enum Step {
    /// Replace a rich range with validated content.
    ReplaceText(RichBlockId, Range<usize>, Arc<InlineContent>),
    /// Apply normalized source edits to a shared rope.
    ReplaceCodeText(RichBlockId, ChangeSet),
    /// Paint a family, evicting covered values of that family.
    AddMark(RichBlockId, MarkSpan),
    /// Clear the given family over the range.
    RemoveMark(RichBlockId, MarkSpan),
    /// Insert an identity-free subtree at a sibling gap.
    InsertBlock(ParentId, usize, Box<Block>),
    /// Remove an entire subtree.
    DeleteBlock(RichBlockId),
    /// Split at a text boundary and direct child gap.
    SplitBlock(RichBlockId, usize, usize),
    /// Join adjacent compatible siblings into the first.
    JoinBlock(RichBlockId, RichBlockId),
    /// Change type while retaining compatible content and attributes.
    ConvertBlock(RichBlockId, BlockKind),
    /// Move to a post-removal gap.
    MoveSubtree(RichBlockId, ParentId, usize),
    /// Wrap a nonempty sibling range in a fresh container.
    WrapInContainer(ParentId, Range<usize>, BlockKind),
    /// Lift children into their wrapper's slot.
    UnwrapContainer(RichBlockId),
    /// Change grid structure while retaining the table identity.
    TableStructurePatch(RichBlockId, TableMutation),
}
impl DocState {
    /// Check the schema and depth budget for a new flow block before building
    /// its children. A table requires two further levels for rows and cells.
    pub fn check_insertion(&self, parent: ParentId, kind: &BlockKind) -> Result<()> {
        let levels = if matches!(kind, BlockKind::Table { .. }) {
            3
        } else {
            1
        };
        if self.depth(parent)? + levels > self.schema.max_depth.min(64) {
            return Err(DocError::Depth);
        }
        self.admissible(parent, kind, &None)
    }
    /// Validate a whole forest at its actual insertion depth.
    pub fn check_insert_blocks(&self, parent: ParentId, blocks: &[Block]) -> Result<()> {
        let depth = self.depth(parent)? + 1;
        for block in blocks {
            self.admissible(parent, &block.kind, &None)?;
            block.validate(depth, self.schema.max_depth.min(64))?;
        }
        Ok(())
    }
    /// Validate a conversion, optionally assuming the caller clears the body first.
    pub fn check_conversion(
        &self,
        id: RichBlockId,
        kind: &BlockKind,
        clear_content: bool,
    ) -> Result<()> {
        let node = self.block_by_id(id)?;
        node.check_body_conversion(kind, clear_content)?;
        self.admissible(self.parent_of(id)?, kind, &node.children_root)
    }
    /// Check a move or change of kind with the existing content and children.
    pub fn check_placement(
        &self,
        id: RichBlockId,
        parent: ParentId,
        kind: &BlockKind,
    ) -> Result<()> {
        let node = self.block_by_id(id)?;
        if !node.kind.flow() {
            return Err(Schema);
        }
        if node.kind() != kind {
            node.check_body_conversion(kind, false)?;
        }
        let mut ancestor = parent;
        let mut depth = 1 + node.subtree_height();
        while let ParentId::Block(owner) = ancestor {
            if owner == id {
                return Err(Schema);
            }
            depth += 1;
            ancestor = self.parent_of(owner)?;
        }
        if depth > self.schema.max_depth.min(64) {
            return Err(DocError::Depth);
        }
        self.admissible(parent, kind, &node.children_root)
    }
}
impl BlockNode {
    fn check_body_conversion(&self, kind: &BlockKind, clear: bool) -> Result<()> {
        let divider = *self.kind == BlockKind::Paragraph
            && *kind == BlockKind::Divider
            && (clear || self.end() == 0);
        if self.kind.grid()
            || kind.grid()
            || (self.kind.atomic() != kind.atomic() && !divider)
            || (!clear && kind.code() && self.inline().is_some_and(|i| !i.is_plain()))
        {
            return Err(Schema);
        }
        Ok(())
    }
}
impl Step {
    /// Plain rich-text replacement.
    pub fn text(id: RichBlockId, r: Range<usize>, s: &str) -> Self {
        Self::ReplaceText(id, r, Arc::new(InlineContent::plain(s)))
    }
    /// Insert a subtree.
    pub fn insert(parent: ParentId, index: usize, b: Block) -> Self {
        Self::InsertBlock(parent, index, Box::new(b))
    }
}
/// Exact join boundary, including the pre-edit records and their original attributes.
#[derive(Debug, Clone)]
pub struct JoinBoundary {
    target: Arc<BlockNode>,
    absorbed: Arc<BlockNode>,
}
impl JoinBoundary {
    /// Original target, including runs and object gaps.
    pub fn target(&self) -> &BlockNode {
        &self.target
    }
    /// Original sibling, including its identity, kind and attributes.
    pub fn absorbed(&self) -> &BlockNode {
        &self.absorbed
    }
    /// Original text cut and child cut.
    pub fn cuts(&self) -> (usize, usize) {
        (self.target.end(), self.target.child_count())
    }
}
/// A materialized transition between persistent roots, including concrete IDs.
#[derive(Debug, Clone)]
pub struct AtomicPatch {
    pub(crate) base: Arc<DocState>,
    pub(crate) target: Arc<DocState>,
    pub(crate) touched: Arc<[RichBlockId]>,
}
impl AtomicPatch {
    /// Resulting version, with identities allocated at initial commit.
    pub fn target(&self) -> &Arc<DocState> {
        &self.target
    }
    /// Restore against the exact expected base. Only changed records require
    /// fresh generations. Detached IDs are already reserved by the high-water mark.
    pub fn apply(&self, base: &Arc<DocState>) -> Result<Arc<DocState>> {
        if !Arc::ptr_eq(&self.base.version, &base.version) || self.target.doc_id != base.doc_id {
            return Err(DocError::StalePatch);
        }
        if Arc::ptr_eq(&self.base, &self.target) {
            return Ok(base.clone());
        }
        let mut state = (*self.target).clone();
        state.revision = add(base.revision, 1)?;
        // The first forward application can itself introduce new identities.
        state.counters.next_block_id = state
            .counters
            .next_block_id
            .max(base.counters.next_block_id);
        state.counters.next_page_id = state.counters.next_page_id.max(base.counters.next_page_id);
        state.counters.next_content_stamp = state
            .counters
            .next_content_stamp
            .max(base.counters.next_content_stamp);
        state.stats = MutationStats::default();
        // Earlier undos may have refreshed unrelated blocks. Carry those
        // generations over by visiting only divergent radix paths.
        base.blocks.changed_stamps(&self.base.blocks, |id, stamp| {
            if self.touched.binary_search(&id).is_err() {
                let mut node = state.block_by_id(id)?.clone();
                node.content_stamp = stamp;
                state.update(node)?;
            }
            Ok(())
        })?;
        for &id in self.touched.iter() {
            if let Ok(n) = state.block_by_id(id) {
                let mut n = n.clone();
                n.content_stamp = state.counters.stamp()?;
                state.update(n)?;
            }
        }
        Ok(Arc::new(state))
    }
}
/// Trusted inverse. Persistent roots preserve evicted runs, detached subtrees,
/// and scalar boundaries even when a splice formed a new grapheme or CRLF.
#[derive(Debug, Clone)]
pub struct InversePatch {
    pub(crate) patch: AtomicPatch,
    pub(crate) joins: Vec<JoinBoundary>,
}
impl InversePatch {
    /// Captured boundaries in transaction order.
    pub fn joins(&self) -> &[JoinBoundary] {
        &self.joins
    }
    /// Apply only to the exact committed version.
    pub fn apply(&self, base: &Arc<DocState>) -> Result<Arc<DocState>> {
        self.patch.apply(base)
    }
}
/// All results of one atomic publication.
#[derive(Debug, Clone)]
pub struct Commit {
    pub(crate) forward: AtomicPatch,
    pub(crate) inverse: InversePatch,
    pub(crate) mapping: Mapping,
    pub(crate) caret: Option<DocPoint>,
    pub(crate) rows: Option<ChangeDesc>,
}
impl Commit {
    /// Sparse replacements of visible rows in base and final coordinates.
    /// Undo exchanges the two ranges. Unaffected rows preserve their identity.
    pub fn row_changes(&self) -> Option<&ChangeDesc> {
        self.rows.as_ref()
    }

    /// Distinct records created, edited or detached by this transition.
    /// Surviving descendants of an intact move are excluded.
    pub fn touched_blocks(&self) -> &[RichBlockId] {
        &self.forward.touched
    }
    /// Published state.
    pub fn state(&self) -> &Arc<DocState> {
        self.forward.target()
    }
    /// Materialized redo data.
    pub fn forward(&self) -> &AtomicPatch {
        &self.forward
    }
    /// Trusted restoration data.
    pub fn inverse(&self) -> &InversePatch {
        &self.inverse
    }
    /// Coordinate mapping.
    pub fn mapping(&self) -> &Mapping {
        &self.mapping
    }
    /// Landing position for a planned selection replacement.
    pub fn caret(&self) -> Option<DocPoint> {
        self.caret
    }
}
pub(crate) struct Candidate {
    pub state: DocState,
    pub mapping: Mapping,
    rows: Option<ChangeDesc>,
    joins: Vec<JoinBoundary>,
    pub(crate) touched: Vec<RichBlockId>,
}
impl Candidate {
    pub fn new(base: &DocState) -> Self {
        let mut state = base.clone();
        state.version = Arc::new(());
        state.stats = MutationStats::default();
        Self {
            state,
            mapping: Mapping::default(),
            rows: None,
            joins: vec![],
            touched: vec![],
        }
    }
    pub fn finish(mut self, base: Arc<DocState>, caret: Option<DocPoint>) -> Commit {
        self.touched.sort_unstable();
        self.touched.dedup();
        let touched: Arc<[_]> = self.touched.into();
        let target = if self.mapping.steps.is_empty() {
            base.clone()
        } else {
            Arc::new(self.state)
        };
        Commit {
            forward: AtomicPatch {
                base: base.clone(),
                target: target.clone(),
                touched: touched.clone(),
            },
            inverse: InversePatch {
                patch: AtomicPatch {
                    base: target,
                    target: base,
                    touched,
                },
                joins: self.joins,
            },
            mapping: self.mapping,
            rows: self.rows,
            caret,
        }
    }
    fn create(&mut self, b: Block, existing: Option<RichBlockId>) -> Result<Arc<BlockNode>> {
        let id = match existing {
            Some(id) => id,
            None => self.state.counters.block()?,
        };
        self.touched.push(id);
        let children_root = self.create_list(b.children)?;
        self.state.own_list(&children_root, ParentId::Block(id));
        let n = Arc::new(BlockNode {
            id,
            body: Body::new(&b.kind, b.content),
            kind: Arc::new(b.kind),
            attrs: Arc::new(b.attrs),
            children_root,
            content_stamp: self.state.counters.stamp()?,
        });
        self.state.blocks.set(id, n.clone());
        Ok(n)
    }
    fn create_list(&mut self, blocks: Vec<Block>) -> Result<List> {
        let mut nodes = Vec::with_capacity(blocks.len());
        for b in blocks {
            nodes.push(self.create(b, None)?)
        }
        self.state.build(nodes)
    }
    // Preserve per-root mapping and recovery tokens, but build the final
    // sibling index and visible row replacement only once.
    pub(crate) fn replace_roots(&mut self, mut blocks: Vec<Block>) -> Result<DocPoint> {
        if blocks.is_empty() {
            blocks.push(Block::default());
        }
        self.state.check_insert_blocks(ParentId::Root, &blocks)?;
        let old = self.state.clone();
        let old_rows = old.visible_row_count() as usize;
        self.execute(|candidate| {
            let mut removed = Vec::with_capacity(old.total_blocks() as usize);
            candidate
                .state
                .detach(Some(old.root_page.clone()), true, &mut removed);
            candidate.touched.extend_from_slice(&removed);
            let mut nodes = Vec::with_capacity(blocks.len());
            for (index, b) in blocks.into_iter().enumerate() {
                let node = candidate.create(b, None)?;
                candidate
                    .mapping
                    .push(StepMap::InsertSubtree(node.id, ParentId::Root, index));
                nodes.push(node);
            }
            let list = candidate.state.build(nodes)?;
            candidate.state.install(ParentId::Root, list)?;
            let end =
                candidate.gap(ParentId::Root, candidate.state.child_count(ParentId::Root)?)?;
            // Detachment emits preorder, so each removed subtree occupies one slice.
            let mut rest = removed.as_slice();
            while let Some(&id) = rest.first() {
                let (subtree, tail) = rest.split_at(old.block_by_id(id)?.subtree_len() as usize);
                candidate
                    .mapping
                    .push(StepMap::DeleteSubtree(id, subtree.into(), end));
                rest = tail;
            }
            Ok(())
        })?;
        let new_rows = self.state.visible_row_count() as usize;
        let rows = ChangeDesc::from_edits(
            old_rows,
            [fret_editor_core::ChangeSpec::replace(0, old_rows, new_rows)],
        )
        .map_err(|_| Schema)?;
        compose_rows(&mut self.rows, Some(rows))?;
        self.gap(ParentId::Root, self.state.child_count(ParentId::Root)?)
    }
    fn change(&mut self, mut n: BlockNode) -> Result<()> {
        n.content_stamp = self.state.counters.stamp()?;
        self.touched.push(n.id);
        self.state.update(n)
    }
    fn place(&mut self, parent: ParentId, index: usize, node: Arc<BlockNode>) -> Result<()> {
        self.state
            .admissible(parent, &node.kind, &node.children_root)?;
        self.insert_node(parent, index, node)
    }
    fn insert_node(&mut self, parent: ParentId, index: usize, node: Arc<BlockNode>) -> Result<()> {
        let list = self.state.list(parent)?;
        let (a, b) = self.state.split(list, index)?;
        let mid = self.state.build(vec![node])?;
        let list = self.state.splice_pages(a, mid, b)?;
        self.state.install(parent, list)
    }
    fn take(
        &mut self,
        id: RichBlockId,
        recursive: bool,
    ) -> Result<(ParentId, usize, Vec<RichBlockId>)> {
        let parent = self.state.parent_of(id)?;
        let i = self.state.sibling_index(id)?;
        let list = self.state.list(parent)?;
        let (a, mid, b) = self.state.cut(list, i..i + 1)?;
        let mut removed = vec![];
        self.state.detach(mid, recursive, &mut removed);
        self.touched.extend_from_slice(&removed);
        let mut list = self.state.concat(a, b)?;
        if parent == ParentId::Root && list.is_none() {
            list = self.create_list(vec![Block::default()])?;
            let fresh = self.touched.last().copied().ok_or(Schema)?;
            self.mapping.push(StepMap::InsertSubtree(fresh, parent, 0));
        }
        self.state.install(parent, list)?;
        Ok((parent, i, removed))
    }
    fn depth_check(&self, parent: ParentId, extra: u16, height: u16) -> Result<()> {
        let depth = self
            .state
            .depth(parent)?
            .checked_add(extra)
            .and_then(|d| d.checked_add(height))
            .ok_or(CapacityExhausted)?;
        if depth > self.state.schema.max_depth.min(64) {
            return Err(DocError::Depth);
        }
        Ok(())
    }
    pub fn gap(&self, parent: ParentId, i: usize) -> Result<DocPoint> {
        self.state.editable_gap(parent, i)
    }
    pub fn step(&mut self, step: Step) -> Result<()> {
        self.run(step, true)
    }
    pub(crate) fn run(&mut self, step: Step, public: bool) -> Result<()> {
        let before = (!matches!(
            step,
            Step::ReplaceText(..)
                | Step::ReplaceCodeText(..)
                | Step::AddMark(..)
                | Step::RemoveMark(..)
        ))
        .then(|| self.state.clone());
        let start = self.mapping.steps.len();
        self.execute(|candidate| candidate.apply_step(step, public))?;
        if let Some(before) = before {
            compose_rows(
                &mut self.rows,
                row_delta(&before, &self.state, &self.mapping.steps[start..])?,
            )?;
        }
        Ok(())
    }
    fn execute(&mut self, apply: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let first = self.mapping.steps.is_empty();
        apply(self)?;
        if first && !self.mapping.steps.is_empty() {
            self.state.revision = add(self.state.revision, 1)?;
        }
        Ok(())
    }
    pub(crate) fn replay_insert(
        &mut self,
        node: Arc<BlockNode>,
        parent: ParentId,
        index: usize,
    ) -> Result<()> {
        self.depth_check(parent, 1, node.subtree_height())?;
        let id = node.id;
        self.state.index_subtree(&node, &mut self.touched);
        self.place(parent, index, node)?;
        self.mapping.push(StepMap::InsertSubtree(id, parent, index));
        self.state.revision = add(self.state.revision, 1)?;
        Ok(())
    }
    pub(crate) fn replay_content(&mut self, mut node: Arc<BlockNode>, map: &Mapping) -> Result<()> {
        let id = node.id;
        let far = self.state.block_by_id(id)?;
        if matches!(map.steps(), [StepMap::Convert(..)]) {
            self.state
                .admissible(self.state.parent_of(id)?, &node.kind, &far.children_root)?;
        }
        // Disjoint header edits can still straddle a change to a descendant.
        // Never import the other endpoint's child list in that case.
        let same_children = match (&node.children_root, &far.children_root) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if !same_children {
            Arc::make_mut(&mut node).children_root = far.children_root.clone();
        }
        self.state.update_shared(node)?;
        self.touched.push(id);
        self.mapping = map.clone();
        self.state.revision = add(self.state.revision, 1)?;
        Ok(())
    }
    // Native offsets were validated against the same snapshot. A temporary
    // seam between the two deletions need not survive as a grapheme stop.
    pub(crate) fn delete_inline_ranges(
        &mut self,
        id: RichBlockId,
        changes: &ChangeSet,
    ) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        self.execute(|candidate| {
            let mut n = candidate.state.block_by_id(id)?.clone();
            let Body::Inline(c) = &mut n.body else {
                return Err(Schema);
            };
            let ranges: SmallVec<[Range<usize>; 2]> =
                changes.edits().map(|e| e.from..e.to).collect();
            let content = Arc::make_mut(c);
            for range in ranges.into_iter().rev() {
                content.splice(range, &InlineContent::default(), false)?;
            }
            candidate.change(n)?;
            candidate
                .mapping
                .push(StepMap::Text(id, changes.desc().clone()));
            Ok(())
        })
    }
    pub(crate) fn run_code(&mut self, id: RichBlockId, c: &ChangeSet, public: bool) -> Result<()> {
        self.execute(|candidate| candidate.code_edit(id, c, public))
    }
    fn code_edit(&mut self, id: RichBlockId, c: &ChangeSet, public: bool) -> Result<()> {
        let mut n = self.state.block_by_id(id)?.clone();
        if c.inserted_text().contains(OBJECT) {
            return Err(Schema);
        }
        if public && c.edits().any(|e| !n.boundary(e.from) || !n.boundary(e.to)) {
            return Err(InvalidBoundary);
        }
        let Body::Code(rope) = &mut n.body else {
            return Err(Schema);
        };
        // A normalized no-op can still carry scalar validation points.
        rope.apply_change_set(c).map_err(|_| InvalidBoundary)?;
        if c.is_empty() {
            return Ok(());
        }
        self.change(n)?;
        self.mapping.push(StepMap::Text(id, c.desc().clone()));
        Ok(())
    }
    fn apply_step(&mut self, step: Step, public: bool) -> Result<()> {
        use Step::*;
        let map = match step {
            ReplaceText(id, r, insert) => {
                let mut n = self.state.block_by_id(id)?.clone();
                let content = n.inline().ok_or(Schema)?;
                if r.start == r.end && insert.is_empty() {
                    return content
                        .valid(r.start, public)
                        .then_some(())
                        .ok_or(InvalidBoundary);
                }
                let len = n.end();
                let Body::Inline(c) = &mut n.body else {
                    return Err(Schema);
                };
                Arc::make_mut(c).splice(r.clone(), &insert, public)?;
                let d = ChangeDesc::from_edits(
                    len,
                    [fret_editor_core::ChangeSpec::replace(
                        r.start,
                        r.end,
                        insert.len(),
                    )],
                )
                .map_err(|_| InvalidBoundary)?;
                self.change(n)?;
                StepMap::Text(id, d)
            }
            ReplaceCodeText(id, c) => return self.code_edit(id, &c, public),
            AddMark(id, ref span) | RemoveMark(id, ref span) => {
                let mut n = self.state.block_by_id(id)?.clone();
                if n.inline().is_none() {
                    return Err(Schema);
                }
                let Body::Inline(c) = &mut n.body else {
                    return Err(Schema);
                };
                Arc::make_mut(c).paint(span.clone(), matches!(step, AddMark(..)))?;
                let len = n.end();
                self.change(n)?;
                StepMap::Mark(id, span.range.clone(), len)
            }
            InsertBlock(parent, i, b) => {
                self.state
                    .check_insert_blocks(parent, std::slice::from_ref(&b))?;
                let n = self.create(*b, None)?;
                let id = n.id;
                self.place(parent, i, n)?;
                StepMap::InsertSubtree(id, parent, i)
            }
            DeleteBlock(id) => {
                if !self.state.block_by_id(id)?.kind.flow() {
                    return Err(Schema);
                }
                let (p, i, ids) = self.take(id, true)?;
                StepMap::DeleteSubtree(id, ids.into(), self.gap(p, i)?)
            }
            SplitBlock(id, at, child_cut) => self.split_block(id, at, child_cut)?,
            JoinBlock(a, b) => self.join(a, b)?,
            ConvertBlock(id, k) => {
                let mut n = self.state.block_by_id(id)?.clone();
                self.state.check_conversion(id, &k, false)?;
                let divider = !n.kind.atomic() && k.atomic();
                if n.kind.code() != k.code() {
                    n.body = Body::new(&k, InlineContent::plain(&n.text()))
                }
                n.kind = Arc::new(k);
                let change = if divider {
                    ChangeDesc::from_edits(0, [fret_editor_core::ChangeSpec::insert(0, 1)])
                        .map_err(|_| InvalidBoundary)?
                } else {
                    ChangeDesc::empty(n.end())
                };
                self.change(n)?;
                StepMap::Convert(id, change)
            }
            MoveSubtree(id, parent, i) => {
                let node = self.state.blocks.get(id).ok_or(MissingBlock)?.clone();
                self.state.check_placement(id, parent, &node.kind)?;
                if self.state.parent_of(id)? == parent && self.state.sibling_index(id)? == i {
                    return Ok(());
                }
                if self.state.parent_of(id)? == ParentId::Root
                    && self.state.root_page.sum.direct_children == 1
                {
                    return Err(InvalidBoundary);
                }
                self.take(id, false)?;
                self.state.blocks.set(id, node.clone());
                self.place(parent, i, node)?;
                StepMap::Move(id)
            }
            WrapInContainer(parent, r, k) => {
                if !k.container() || r.is_empty() {
                    return Err(Schema);
                }
                let list = self.state.list(parent)?;
                let (a, children, b) = self.state.cut(list, r)?;
                self.depth_check(
                    parent,
                    2,
                    children.as_ref().ok_or(Schema)?.sum.subtree_height,
                )?;
                self.state.admissible(parent, &k, &children)?;
                let mut wrapper = self.create(Block::new(k, ""), None)?;
                let id = wrapper.id;
                let retained = children.clone().ok_or(Schema)?;
                self.state.own_list(&children, ParentId::Block(id));
                Arc::make_mut(&mut wrapper).children_root = children;
                self.state.blocks.set(id, wrapper.clone());
                let mid = self.state.build(vec![wrapper])?;
                let list = self.state.splice_pages(a, mid, b)?;
                self.state.install(parent, list)?;
                StepMap::Wrap(id, retained)
            }
            UnwrapContainer(id) => {
                let n = self.state.block_by_id(id)?.clone();
                if !n.kind.container() || n.children_root.is_none() {
                    return Err(Schema);
                }
                let parent = self.state.parent_of(id)?;
                let i = self.state.sibling_index(id)?;
                if let ParentId::Block(p) = parent {
                    let k = self.state.block_by_id(p)?.kind();
                    if !k.container()
                        || k.list() && n.children_root.as_ref().unwrap().sum.invalid_list_child
                    {
                        return Err(Schema);
                    }
                }
                let list = self.state.list(parent)?;
                let (a, mid, b) = self.state.cut(list, i..i + 1)?;
                self.state.detach(mid, false, &mut self.touched);
                let list = self.state.splice_pages(a, n.children_root.clone(), b)?;
                self.state.install(parent, list)?;
                StepMap::Unwrap(id, n.children_root.ok_or(Schema)?, self.gap(parent, i)?)
            }
            TableStructurePatch(id, mutation) => return self.table_mutation(id, mutation),
        };
        self.mapping.push(map);
        Ok(())
    }
    fn split_block(&mut self, id: RichBlockId, at: usize, child_cut: usize) -> Result<StepMap> {
        let mut left = self.state.block_by_id(id)?.clone();
        if left.kind.grid() || left.kind.atomic() {
            return Err(Schema);
        }
        if !left.boundary(at) {
            return Err(InvalidBoundary);
        }
        let parent = self.state.parent_of(id)?;
        let i = self.state.sibling_index(id)?;
        let mut right = left.clone();
        let end = left.end();
        match (&mut left.body, &mut right.body) {
            (Body::Inline(l), Body::Inline(r)) => {
                Arc::make_mut(l).splice(at..end, &InlineContent::default(), false)?;
                Arc::make_mut(r).splice(0..at, &InlineContent::default(), false)?
            }
            (Body::Code(l), Body::Code(r)) => {
                (*l, *r) = l.clone().split_at_byte(at).map_err(|_| InvalidBoundary)?
            }
            _ => unreachable!(),
        }
        (left.children_root, right.children_root) =
            self.state.split(left.children_root, child_cut)?;
        let into = self.state.counters.block()?;
        right.id = into;
        right.content_stamp = self.state.counters.stamp()?;
        self.touched.push(into);
        self.change(left)?;
        self.state
            .own_list(&right.children_root, ParentId::Block(into));
        let right = Arc::new(right);
        self.state.blocks.set(into, right.clone());
        self.place(parent, i + 1, right)?;
        Ok(StepMap::Split(id, at, into, child_cut))
    }
    fn join(&mut self, a: RichBlockId, b: RichBlockId) -> Result<StepMap> {
        let parent = self.state.parent_of(a)?;
        if parent != self.state.parent_of(b)?
            || self.state.sibling_index(a)? + 1 != self.state.sibling_index(b)?
        {
            return Err(Schema);
        }
        let first = self.state.blocks.get(a).ok_or(MissingBlock)?.clone();
        let second = self.state.blocks.get(b).ok_or(MissingBlock)?.clone();
        if !compatible(&first, &second) {
            return Err(Schema);
        }
        let cut = first.end();
        let child_cut = first.child_count();
        let mut target = (*first).clone();
        match (&mut target.body, &second.body) {
            (Body::Inline(l), Body::Inline(r)) => Arc::make_mut(l).splice(cut..cut, r, false)?,
            (Body::Code(l), Body::Code(r)) => {
                *l = Rope::try_concat(l.clone(), r.clone()).map_err(|_| CapacityExhausted)?
            }
            _ => return Err(Schema),
        }
        self.take(b, false)?;
        target.children_root = self
            .state
            .concat(target.children_root, second.children_root.clone())?;
        self.state
            .admissible(parent, &target.kind, &target.children_root)?;
        self.change(target)?;
        self.joins.push(JoinBoundary {
            target: first,
            absorbed: second,
        });
        Ok(StepMap::Join(a, b, cut, child_cut))
    }
}
pub(crate) fn compatible(a: &BlockNode, b: &BlockNode) -> bool {
    !a.kind.grid()
        && !b.kind.grid()
        && !a.kind.atomic()
        && !b.kind.atomic()
        && a.kind.code() == b.kind.code()
        && (b.children_root.is_none()
            || a.kind.container()
                && (!a.kind.list() || !b.children_root.as_ref().unwrap().sum.invalid_list_child))
}
impl DocState {
    /// Import a validated flow, allocating identities in structural order.
    pub fn new(
        doc_id: DocumentId,
        schema: DocumentSchema,
        mut blocks: Vec<Block>,
    ) -> Result<Arc<Self>> {
        if blocks.is_empty() {
            blocks.push(Block::default())
        }
        for b in &blocks {
            if !b.kind.flow() {
                return Err(Schema);
            }
            b.validate(1, schema.max_depth)?;
        }
        let mut candidate = Candidate::new(&Self::empty(doc_id, schema));
        candidate.state.revision = 1;
        let list = candidate.create_list(blocks)?;
        candidate.state.install(ParentId::Root, list)?;
        Ok(Arc::new(candidate.state))
    }
}
