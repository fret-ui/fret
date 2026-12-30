use super::*;
use std::collections::HashSet;
use unicode_segmentation::UnicodeSegmentation;

/// Directed logical selection, independent of visual affinity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocSelection {
    /// Anchor followed by active endpoint.
    Text(DocPoint, DocPoint),
    /// Structural blocks in arbitrary order, possibly nested.
    Blocks(Vec<RichBlockId>),
}
/// Identity-free clipboard fragment.
#[derive(Debug, Clone)]
pub enum DocSlice {
    /// A single rich fragment.
    Inline(Arc<InlineContent>),
    /// A complete flow, including nested subtrees.
    Blocks(Vec<Block>),
}
impl DocSlice {
    /// Sanitized plain fragment.
    pub fn text(text: &str) -> Self {
        Self::Inline(Arc::new(InlineContent::plain(text)))
    }
    fn blocks(self) -> Vec<Block> {
        match self {
            Self::Inline(i) if i.is_empty() => vec![],
            Self::Inline(i) => vec![Block {
                content: (*i).clone(),
                ..Block::default()
            }],
            Self::Blocks(b) => b,
        }
    }
}
// A splice can form a new grapheme spanning the original insertion gap.
fn snap_valid_boundary_floor(node: &BlockNode, offset: usize) -> usize {
    let offset = offset.min(node.end());
    if node.boundary(offset) {
        return offset;
    }
    let content = match &node.body {
        Body::Code(rope) => return rope.snap_grapheme_floor(offset),
        Body::Inline(content) => content,
    };
    // UAX #29 can group a sentinel with adjacent combining marks. Its
    // trailing edge remains a legal stop inside that cluster.
    match content.storage() {
        BlockText::Compact(text) => {
            let end = text.floor_char_boundary(offset);
            let floor = text
                .grapheme_indices(true)
                .take_while(|(i, _)| *i <= end)
                .last()
                .map_or(0, |(i, _)| i);
            text[floor..end]
                .rfind(OBJECT)
                .map_or(floor, |i| floor + i + OBJECT.len_utf8())
        }
        BlockText::Rope(rope) => {
            let floor = rope.snap_grapheme_floor(offset);
            let mut stop = floor;
            if !content.objects().is_empty()
                && let Ok(chunks) = rope.chunks_in(floor..rope.snap_boundary_floor(offset))
            {
                let mut base = floor;
                for chunk in chunks {
                    if let Some(i) = chunk.rfind(OBJECT) {
                        stop = base + i + OBJECT.len_utf8();
                    }
                    base += chunk.len();
                }
            }
            stop
        }
    }
}
impl DocState {
    pub(crate) fn visible_point(&self, p: DocPoint) -> Result<DocPoint> {
        let node = self.block_by_id(p.block)?;
        if !node.kind.editable()
            || self.visible_row_of(p.block)? == VisibleRowLoc::HiddenInCollapsed
        {
            return self.editable_gap(ParentId::Block(p.block), 0);
        }
        Ok(DocPoint::new(
            p.block,
            snap_valid_boundary_floor(node, p.offset),
        ))
    }
}
impl Candidate {
    fn replace_inline(
        &mut self,
        id: RichBlockId,
        r: Range<usize>,
        text: Arc<InlineContent>,
    ) -> Result<DocPoint> {
        let node = self.state.block_by_id(id)?;
        let end = r.start.checked_add(text.len()).ok_or(CapacityExhausted)?;
        if node.kind.code() {
            if !text.is_plain() {
                return Err(Schema);
            }
            let edit = ChangeSet::from_edits(
                node.end(),
                [TextEdit::replace(r.start, r.end, &text.text())],
            )
            .map_err(|_| InvalidBoundary)?;
            self.step(Step::ReplaceCodeText(id, edit))?
        } else {
            self.step(Step::ReplaceText(id, r, text))?
        }
        Ok(DocPoint::new(id, end))
    }
    fn paste(
        &mut self,
        parent: ParentId,
        index: usize,
        blocks: Vec<Block>,
    ) -> Result<Option<DocPoint>> {
        let mut caret = None;
        for (i, b) in blocks.into_iter().enumerate() {
            self.step(Step::insert(parent, index + i, b))?;
            let id = self.state.child(parent, index + i).ok_or(Schema)?;
            let mut n = self.state.block_by_id(id)?;
            while !n.kind.folded() && n.child_count() > 0 {
                n = self.state.block_by_id(
                    self.state
                        .child(ParentId::Block(n.id), n.child_count() - 1)
                        .ok_or(Schema)?,
                )?;
            }
            caret = Some(DocPoint::new(n.id, n.end()));
        }
        Ok(caret)
    }
    fn blocks(&mut self, ids: Vec<RichBlockId>, slice: DocSlice) -> Result<DocPoint> {
        let selected: HashSet<_> = ids.into_iter().collect();
        let mut roots = vec![];
        'next: for &id in &selected {
            let mut p = self.state.parent_of(id)?;
            while let ParentId::Block(owner) = p {
                if selected.contains(&owner) {
                    continue 'next;
                }
                p = self.state.parent_of(owner)?
            }
            if !self.state.block_by_id(id)?.kind.flow() {
                return Err(Schema);
            }
            roots.push((self.state.structural_rank(id)?, id));
        }
        roots.sort_unstable();
        let first = roots.first().ok_or(Schema)?.1;
        let p = self.state.parent_of(first)?;
        let i = self.state.sibling_index(first)?;
        let caret = self.paste(p, i, slice.blocks())?;
        for (_, id) in roots.into_iter().rev() {
            self.step(Step::DeleteBlock(id))?
        }
        match caret {
            Some(p) => Ok(p),
            None => self.gap(p, i),
        }
    }
    fn same(&mut self, start: DocPoint, end: DocPoint, slice: DocSlice) -> Result<DocPoint> {
        let id = start.block;
        let n = self.state.block_by_id(id)?;
        let parent = self.state.parent_of(id)?;
        let i = self.state.sibling_index(id)?;
        if n.kind.atomic() {
            if start.offset != end.offset {
                return self.blocks(vec![id], slice);
            }
            return Ok(self
                .paste(parent, i + start.offset, slice.blocks())?
                .unwrap_or(start));
        }
        match slice {
            DocSlice::Inline(c) => self.replace_inline(id, start.offset..end.offset, c),
            DocSlice::Blocks(blocks) => {
                if n.kind.grid() {
                    return Err(Schema);
                }
                self.step(Step::SplitBlock(id, end.offset, 0))?;
                if start.offset < end.offset {
                    self.replace_inline(id, start.offset..end.offset, Arc::default())?;
                }
                Ok(self.paste(parent, i + 1, blocks)?.unwrap_or(start))
            }
        }
    }
    fn cross(&mut self, start: DocPoint, end: DocPoint, slice: DocSlice) -> Result<DocPoint> {
        let a = start.block;
        let b = end.block;
        let first = self.state.block_by_id(a)?;
        let last = self.state.block_by_id(b)?;
        let atomic_start = first.kind.atomic();
        let atomic_end = last.kind.atomic();
        let tail = first.end();
        let parent = self.state.parent_of(a)?;
        let index = self.state.sibling_index(a)?;
        if first.kind.grid() && matches!(slice, DocSlice::Blocks(_)) {
            return Err(Schema);
        }
        // Preorder intervals containing the end must keep their ancestor shell.
        // A table already entered at the start has no shell in the open interval.
        // For both partial cases, walking through rows reaches each covered cell.
        let mut cursor = add(self.state.structural_rank(a)?, 1)?;
        let stop = self.state.structural_rank(b)?;
        let after_start = add(
            cursor,
            first
                .children_root
                .as_ref()
                .map_or(0, |p| p.sum.total_blocks),
        )?;
        let end_inside_start = stop < after_start;
        if first.kind.folded() {
            cursor = after_start;
        }
        let mut remove = vec![];
        let mut clear = vec![];
        while cursor < stop {
            let id = self.state.block_at_rank(cursor).ok_or(Schema)?;
            let n = self.state.block_by_id(id)?;
            let after = cursor + 1 + n.children_root.as_ref().map_or(0, |p| p.sum.total_blocks);
            if *n.kind == BlockKind::TableCell {
                clear.push((id, n.end()));
            } else if n.kind.flow() && after <= stop {
                remove.push(id);
                cursor = after;
                continue;
            } else if n.kind.editable() {
                clear.push((id, n.end()));
            }
            cursor += 1;
        }
        for (id, len) in clear {
            if len > 0 {
                self.replace_inline(id, 0..len, Arc::default())?;
            }
        }
        for id in remove.into_iter().rev() {
            self.step(Step::DeleteBlock(id))?
        }
        if atomic_end {
            if end.offset == 1 {
                self.step(Step::DeleteBlock(b))?
            }
        } else if end.offset > 0 {
            self.replace_inline(b, 0..end.offset, Arc::default())?;
        }
        if atomic_start {
            let caret = self.paste(parent, index + start.offset, slice.blocks())?;
            if start.offset == 0 {
                self.step(Step::DeleteBlock(a))?
            }
            return match caret {
                Some(p) => Ok(p),
                None => self.gap(parent, index + start.offset),
            };
        }
        let caret = match slice {
            DocSlice::Inline(c) => self.replace_inline(a, start.offset..tail, c)?,
            DocSlice::Blocks(blocks) => {
                self.replace_inline(a, start.offset..tail, Arc::default())?;
                let (owner, slot) = if end_inside_start {
                    (ParentId::Block(a), 0)
                } else {
                    (parent, index + 1)
                };
                self.paste(owner, slot, blocks)?.unwrap_or(start)
            }
        };
        if !atomic_end
            && self.state.parent_of(b)? == parent
            && self.state.sibling_index(b)? == index + 1
            && compatible(self.state.block_by_id(a)?, self.state.block_by_id(b)?)
        {
            self.step(Step::JoinBlock(a, b))?
        }
        Ok(caret)
    }
    fn replace(&mut self, selection: &DocSelection, slice: DocSlice) -> Result<DocPoint> {
        let slice = match slice {
            DocSlice::Blocks(b) if b.is_empty() => DocSlice::Inline(Arc::default()),
            other => other,
        };
        let caret = match selection {
            DocSelection::Blocks(ids) => self.blocks(ids.clone(), slice),
            DocSelection::Text(a, b) => {
                for p in [a, b] {
                    if !self.state.block_by_id(p.block)?.boundary(p.offset)
                        || self.state.visible_row_of(p.block)? == VisibleRowLoc::HiddenInCollapsed
                    {
                        return Err(InvalidBoundary);
                    }
                }
                let reverse = self
                    .state
                    .compare_order(a.block, b.block)?
                    .then(a.offset.cmp(&b.offset))
                    .is_gt();
                let (start, end) = if reverse { (*b, *a) } else { (*a, *b) };
                if start.block == end.block {
                    self.same(start, end, slice)
                } else {
                    self.cross(start, end, slice)
                }
            }
        }?;
        self.state.visible_point(caret)
    }
}
/// Plan and validate one atomic selection replacement without publishing it.
pub fn replace_selection(
    doc: &Arc<DocState>,
    selection: &DocSelection,
    slice: DocSlice,
) -> Result<Commit> {
    let mut candidate = Candidate::new(doc);
    let caret = candidate.replace(selection, slice)?;
    Ok(candidate.finish(doc.clone(), Some(caret)))
}
