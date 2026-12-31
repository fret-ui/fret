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
/// Text boundaries and unselected rectangular padding of a copied flow.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct SliceEdges {
    open_start: bool,
    open_end: bool,
    leading_cells: usize,
    trailing_cells: usize,
}
impl SliceEdges {
    // The final body can be inside several open containers. A grid forms
    // one boundary regardless of how many cells it contains.
    fn boundaries(blocks: &[Block]) -> (Option<&Block>, Option<&Block>) {
        let mut last = blocks.last();
        while let Some(b) = last
            && b.kind.container()
            && !b.kind.folded()
            && !b.children.is_empty()
        {
            last = b.children.last();
        }
        (blocks.first(), last)
    }
    fn open(block: Option<&Block>) -> bool {
        block.is_some_and(|b| !b.kind.atomic() && !b.kind.grid())
    }
    pub(super) fn validate(&self, blocks: &[Block]) -> Result<()> {
        let (first, last) = Self::boundaries(blocks);
        for (block, open, count, leading) in [
            (first, self.open_start, self.leading_cells, true),
            (last, self.open_end, self.trailing_cells, false),
        ] {
            if open != Self::open(block) {
                return Err(DocError::Clipboard);
            }
            if count == 0 {
                continue;
            }
            let table = block
                .filter(|b| matches!(b.kind, BlockKind::Table { .. }))
                .ok_or(DocError::Clipboard)?;
            let row = if leading {
                table.children.first()
            } else {
                table.children.last()
            }
            .ok_or(DocError::Clipboard)?;
            let cells = &row.children;
            if count >= cells.len() {
                return Err(DocError::Clipboard);
            }
            let padding = if leading {
                &cells[..count]
            } else {
                &cells[cells.len() - count..]
            };
            if padding
                .iter()
                .any(|c| !c.content.is_empty() || !c.attrs.is_empty())
            {
                return Err(DocError::Clipboard);
            }
        }
        Ok(())
    }
}

struct GridRange {
    start: (usize, usize),
    end: (usize, usize),
    cols: Range<usize>,
}
/// Identity-free clipboard fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocSlice {
    /// A single rich fragment.
    Inline(Arc<InlineContent>),
    /// A complete flow, including nested subtrees.
    Blocks(Vec<Block>),
    /// A directed text range spanning structural boundaries.
    Fragment(Vec<Block>, SliceEdges),
}
impl DocSlice {
    /// Sanitized plain fragment.
    pub fn text(text: &str) -> Self {
        Self::Inline(Arc::new(InlineContent::plain(text)))
    }
    /// Block payload, including open fragments.
    pub fn as_blocks(&self) -> Option<&[Block]> {
        match self {
            Self::Inline(_) => None,
            Self::Blocks(b) | Self::Fragment(b, _) => Some(b),
        }
    }
    /// Whether the first and last text bodies can merge with a destination.
    pub fn open_edges(&self) -> (bool, bool) {
        match self {
            Self::Fragment(_, e) => (e.open_start, e.open_end),
            _ => (false, false),
        }
    }
    /// Empty inline content or an absent flow. Atomic blocks count as content.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Inline(i) => i.is_empty(),
            Self::Blocks(b) | Self::Fragment(b, _) => b.is_empty(),
        }
    }
    fn blocks(self) -> Vec<Block> {
        match self {
            Self::Inline(i) if i.is_empty() => vec![],
            Self::Inline(i) => vec![Block {
                content: (*i).clone(),
                ..Block::default()
            }],
            Self::Blocks(b) | Self::Fragment(b, _) => b,
        }
    }
}
impl BlockNode {
    /// Nearest editable stop at or before a byte offset. Both object edges
    /// are hard stops even when UAX #29 groups the sentinel with its neighbors.
    pub fn snap_editable_offset(&self, offset: usize) -> usize {
        let at = offset.min(self.end());
        if self.kind.atomic() {
            return at;
        }
        let content = match &self.body {
            Body::Code(r) => return r.snap_grapheme_floor(at),
            Body::Inline(c) => c,
        };
        match content.storage() {
            BlockText::Compact(t) => {
                let end = t.floor_char_boundary(at);
                if end == t.len() {
                    return end;
                }
                let start = t[..end].rfind(OBJECT).map_or(0, |i| i + OBJECT.len_utf8());
                let segment = t[start..].split(OBJECT).next().unwrap();
                if start + segment.len() == end {
                    return end;
                }
                start
                    + segment
                        .grapheme_indices(true)
                        .take_while(|(i, _)| start + i <= end)
                        .last()
                        .map_or(0, |(i, _)| i)
            }
            BlockText::Rope(r) => {
                let end = r.snap_boundary_floor(at);
                if r.char_at(end) == Some(OBJECT) {
                    return end;
                }
                let floor = r.snap_grapheme_floor(end);
                if content.objects().is_empty() {
                    return floor;
                }
                let mut base = floor;
                for chunk in r.chunks_in(floor..end).unwrap() {
                    if let Some(i) = chunk.find(OBJECT) {
                        return base + i + OBJECT.len_utf8();
                    }
                    base += chunk.len();
                }
                floor
            }
        }
    }
    /// Previous editable stop, saturating at the beginning of the block.
    pub fn prev_editable_offset(&self, offset: usize) -> usize {
        self.snap_editable_offset(offset.saturating_sub(1))
    }
    /// Next editable stop, saturating at the end of the block.
    pub fn next_editable_offset(&self, offset: usize) -> usize {
        if offset >= self.end() || self.kind.atomic() {
            return self.end();
        }
        let at = self.snap_editable_offset(offset);
        let r = match &self.body {
            Body::Code(r) => return r.snap_grapheme_ceil(at + 1),
            Body::Inline(c) => match c.storage() {
                BlockText::Compact(t) => {
                    let suffix = &t[at..];
                    if suffix.starts_with(OBJECT) {
                        return at + OBJECT.len_utf8();
                    }
                    return at
                        + suffix
                            .split(OBJECT)
                            .next()
                            .unwrap()
                            .graphemes(true)
                            .next()
                            .unwrap()
                            .len();
                }
                BlockText::Rope(r) => r,
            },
        };
        if r.char_at(at) == Some(OBJECT) {
            return at + OBJECT.len_utf8();
        }
        let end = r.snap_grapheme_ceil(at + 1);
        let mut base = at;
        for chunk in r.chunks_in(at..end).unwrap() {
            if let Some(i) = chunk.find(OBJECT) {
                return base + i;
            }
            base += chunk.len();
        }
        end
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
        Ok(DocPoint::new(p.block, node.snap_editable_offset(p.offset)))
    }
}
impl DocState {
    fn ordered_points(&self, a: DocPoint, b: DocPoint) -> Result<(DocPoint, DocPoint)> {
        for p in [a, b] {
            if !self.block_by_id(p.block)?.boundary(p.offset)
                || self.visible_row_of(p.block)? == VisibleRowLoc::HiddenInCollapsed
            {
                return Err(InvalidBoundary);
            }
        }
        let reverse = self
            .compare_order(a.block, b.block)?
            .then(a.offset.cmp(&b.offset))
            .is_gt();
        Ok(if reverse { (b, a) } else { (a, b) })
    }
    fn selection_roots(&self, ids: &[RichBlockId]) -> Result<Vec<(u64, RichBlockId)>> {
        let selected: HashSet<_> = ids.iter().copied().collect();
        let mut roots = vec![];
        'next: for &id in &selected {
            let mut p = self.parent_of(id)?;
            while let ParentId::Block(owner) = p {
                if selected.contains(&owner) {
                    continue 'next;
                }
                p = self.parent_of(owner)?
            }
            if !self.block_by_id(id)?.kind.flow() {
                return Err(Schema);
            }
            roots.push((self.structural_rank(id)?, id));
        }
        roots.sort_unstable();
        if roots.is_empty() {
            return Err(Schema);
        }
        Ok(roots)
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
    fn blocks(&mut self, ids: &[RichBlockId], slice: DocSlice) -> Result<DocPoint> {
        if ids.len() == self.state.child_count(ParentId::Root)? {
            let roots = self.state.root_ids();
            if ids == roots || {
                let selected: HashSet<_> = ids.iter().copied().collect();
                roots.iter().all(|id| selected.contains(id))
            } {
                return self.replace_roots(slice.blocks());
            }
        }
        let roots = self.state.selection_roots(ids)?;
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
                return self.blocks(&[id], slice);
            }
            return Ok(self
                .paste(parent, i + start.offset, slice.blocks())?
                .unwrap_or(start));
        }
        match slice {
            DocSlice::Inline(c) => self.replace_inline(id, start.offset..end.offset, c),
            DocSlice::Fragment(_, _) if !n.kind.atomic() && !n.kind.grid() => {
                self.step(Step::SplitBlock(id, end.offset, 0))?;
                let right = self.state.child(parent, i + 1).ok_or(Schema)?;
                self.cross(start, DocPoint::new(right, 0), slice)
            }
            DocSlice::Blocks(blocks) | DocSlice::Fragment(blocks, _) => {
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
    // Match the entire copied forest before publishing any text edits. A
    // boundary cell projects its enclosing grid, while an atomic endpoint
    // contributes a record only when the selection covers the object.
    fn replace_aligned(
        &mut self,
        start: DocPoint,
        end: DocPoint,
        blocks: &[Block],
        edges: SliceEdges,
    ) -> Result<Option<DocPoint>> {
        edges.validate(blocks)?;
        let first_rank = self.state.fragment_start(start)?;
        let mut rank = first_rank;
        let atomic_end = self.state.block_by_id(end.block)?.kind.atomic();
        let stop =
            self.state.structural_rank(end.block)? + u64::from(!atomic_end || end.offset == 1);
        let mut work: Vec<_> = blocks.iter().rev().map(|b| (b, None)).collect();
        let mut edits = Vec::new();
        let mut expected = SliceEdges::default();
        while let Some((block, parent)) = work.pop() {
            if rank >= stop {
                return Ok(None);
            }
            let id = self.state.block_at_rank(rank).ok_or(Schema)?;
            let node = self.state.block_by_id(id)?;
            let owner = match self.state.parent_of(id)? {
                ParentId::Block(p) if self.state.structural_rank(p)? >= first_rank => Some(p),
                _ => None,
            };
            if node.attrs() != &block.attrs || owner != parent {
                return Ok(None);
            }
            if let BlockKind::Table { columns } = node.kind() {
                let BlockKind::Table { columns: copied } = &block.kind else {
                    return Ok(None);
                };
                let grid = self.state.grid_range(node, start, end, &mut expected)?;
                if columns[grid.cols.clone()] != **copied
                    || block.children.len() != grid.end.0 - grid.start.0 + 1
                {
                    return Ok(None);
                }
                for (i, row) in (grid.start.0..=grid.end.0).zip(&block.children) {
                    let row_id = self.state.child(ParentId::Block(id), i).ok_or(Schema)?;
                    if row.kind != BlockKind::TableRow
                        || row.children.len() != grid.cols.len()
                        || self.state.block_by_id(row_id)?.attrs() != &row.attrs
                    {
                        return Ok(None);
                    }
                    for (j, cell) in grid.cols.clone().zip(&row.children) {
                        if (i, j) < grid.start || (i, j) > grid.end {
                            continue;
                        }
                        let cell_id = self.state.child(ParentId::Block(row_id), j).ok_or(Schema)?;
                        if cell.kind != BlockKind::TableCell
                            || self.state.block_by_id(cell_id)?.attrs() != &cell.attrs
                        {
                            return Ok(None);
                        }
                        edits.push((cell_id, &cell.content));
                    }
                }
                rank = stop.min(rank + node.subtree_len());
                continue;
            }
            if node.kind() != &block.kind {
                return Ok(None);
            }
            if !node.kind.atomic() {
                edits.push((id, &block.content));
            }
            rank += if node.kind.folded() && block.children.is_empty() && id != end.block {
                node.subtree_len()
            } else {
                1
            };
            work.extend(block.children.iter().rev().map(|child| (child, Some(id))));
        }
        if rank != stop
            || expected.leading_cells != edges.leading_cells
            || expected.trailing_cells != edges.trailing_cells
        {
            return Ok(None);
        }
        let mut caret = end;
        for (id, content) in edits {
            let from = if id == start.block { start.offset } else { 0 };
            let to = if id == end.block {
                end.offset
            } else {
                self.state.block_by_id(id)?.end()
            };
            let point = self.replace_inline(id, from..to, Arc::new(content.clone()))?;
            if id == end.block {
                caret = point;
            }
        }
        Ok(Some(caret))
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
        if first.kind.grid() && slice.as_blocks().is_some() {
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
        let mut slice = slice;
        let mut right = None;
        let mut left = None;
        if let DocSlice::Fragment(blocks, edges) = &mut slice {
            let accepts = |id, block: &Block| {
                self.state.block_by_id(id).is_ok_and(|node| {
                    !node.kind.atomic()
                        && !node.kind.grid()
                        && block.kind == *node.kind
                        && block.children.is_empty()
                })
            };
            if edges.open_start && blocks.first().is_some_and(|x| accepts(a, x)) {
                left = Some(blocks.remove(0).content);
            }
            if edges.open_end && blocks.last().is_some_and(|x| accepts(b, x)) {
                right = blocks.pop().map(|x| x.content);
            }
        }
        let mut end_caret = None;
        if atomic_end {
            if end.offset == 1 {
                self.step(Step::DeleteBlock(b))?
            }
        } else if let Some(body) = right {
            end_caret = Some(self.replace_inline(b, 0..end.offset, Arc::new(body))?);
        } else if end.offset > 0 {
            self.replace_inline(b, 0..end.offset, Arc::default())?;
        }
        if atomic_start {
            let caret = self.paste(parent, index + start.offset, slice.blocks())?;
            if start.offset == 0 {
                self.step(Step::DeleteBlock(a))?
            }
            return match end_caret.or(caret) {
                Some(p) => Ok(p),
                None => self.gap(parent, index + start.offset),
            };
        }
        let caret = match slice {
            DocSlice::Inline(c) => self.replace_inline(a, start.offset..tail, c)?,
            DocSlice::Blocks(blocks) | DocSlice::Fragment(blocks, _) => {
                let point =
                    self.replace_inline(a, start.offset..tail, Arc::new(left.unwrap_or_default()))?;
                let (owner, slot) = if end_inside_start {
                    (ParentId::Block(a), 0)
                } else {
                    (parent, index + 1)
                };
                let inserted = self.paste(owner, slot, blocks)?;
                if let Some(p) = end_caret {
                    return Ok(p);
                }
                inserted.unwrap_or(point)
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
    pub(crate) fn replace(
        &mut self,
        selection: &DocSelection,
        slice: DocSlice,
    ) -> Result<DocPoint> {
        let slice = match slice {
            DocSlice::Blocks(b) | DocSlice::Fragment(b, _) if b.is_empty() => {
                DocSlice::Inline(Arc::default())
            }
            other => other,
        };
        let caret = match selection {
            DocSelection::Blocks(ids) => self.blocks(ids, slice),
            DocSelection::Text(a, b) => {
                let (start, end) = self.state.ordered_points(*a, *b)?;
                if let DocSlice::Fragment(blocks, edges) = &slice
                    && let Some(caret) = self.replace_aligned(start, end, blocks, *edges)?
                {
                    Ok(caret)
                } else if start.block == end.block {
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

impl DocSlice {
    /// Flatten editable fragments in document order, replacing object sentinels.
    pub fn plain_text(&self) -> String {
        self.plain_text_bounded(usize::MAX).unwrap()
    }
    /// Flatten only if all text and separators fit the byte budget.
    pub fn plain_text_bounded(&self, max_bytes: usize) -> Option<String> {
        let blocks = match self {
            Self::Inline(c) => {
                return (c.len() <= max_bytes).then(|| c.text().replace(OBJECT, "�"));
            }
            Self::Blocks(blocks) | Self::Fragment(blocks, _) => blocks,
        };
        let mut work: Vec<_> = blocks.iter().rev().collect();
        let (leading, trailing) = match self {
            Self::Fragment(_, e) => (e.leading_cells, e.trailing_cells),
            _ => (0, 0),
        };
        // Only a boundary row may contain rectangular padding. The final
        // row in preorder has no pending siblings at any level.
        let mut first_row = true;
        let mut out = String::new();
        let mut first = true;
        while let Some(b) = work.pop() {
            if b.kind == BlockKind::TableRow {
                let from = if first_row { leading } else { 0 };
                let skip = if work.is_empty() { trailing } else { 0 };
                first_row = false;
                work.extend(
                    b.children
                        .iter()
                        .skip(from)
                        .take(b.children.len().saturating_sub(skip).saturating_sub(from))
                        .rev(),
                );
                continue;
            }
            if b.kind.editable() {
                if b.content.len().checked_add(usize::from(!first))? > max_bytes - out.len() {
                    return None;
                }
                if !first {
                    out.push('\n')
                }
                first = false;
                out.push_str(&b.content.text().replace(OBJECT, "�"));
            }
            work.extend(b.children.iter().rev());
        }
        Some(out)
    }
}
// Charge raw payload before cloning it. Wire tags and escaping are charged
// separately by the encoders. Native offsets alone omit folded descendants.
impl DecodeLimits {
    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.max_bytes = self
            .max_bytes
            .checked_sub(bytes)
            .ok_or(DocError::Clipboard)?;
        Ok(())
    }
    fn block(&mut self) -> Result<()> {
        self.max_blocks = self.max_blocks.checked_sub(1).ok_or(DocError::Clipboard)?;
        Ok(())
    }
}
impl BlockNode {
    fn fragment(&self, range: Range<usize>, budget: &mut DecodeLimits) -> Result<InlineContent> {
        budget.charge(range.len())?;
        if let Some(body) = self.inline() {
            for span in body.marks().spans() {
                if span.range().start < range.end && range.start < span.range().end {
                    budget.charge(1)?;
                    if let MarkKind::Link(url) = span.mark() {
                        budget.charge(url.len())?;
                    }
                }
            }
            body.objects().visit(|pos, obj| {
                if range.contains(&pos) {
                    budget.charge(obj.kind.len())?;
                    budget.charge(obj.payload.len())?;
                }
                Ok::<_, DocError>(())
            })?;
        }
        match &self.body {
            Body::Code(r) => Ok(InlineContent::plain(
                &r.slice(range).map_err(|_| InvalidBoundary)?.to_string(),
            )),
            Body::Inline(c) if self.kind.atomic() => Ok(c.as_ref().clone()),
            Body::Inline(c) => c.slice(range),
        }
    }
    fn shell(
        &self,
        range: Range<usize>,
        budget: &mut DecodeLimits,
        columns: Option<Range<usize>>,
    ) -> Result<Block> {
        budget.block()?;
        for (k, v) in self.attrs() {
            budget.charge(k.len())?;
            budget.charge(v.len())?;
        }
        let kind = self.kind();
        match kind {
            BlockKind::Callout { tone, icon } => {
                budget.charge(tone.len())?;
                budget.charge(icon.len())?;
            }
            BlockKind::CodeBlock { language } => budget.charge(language.len())?,
            BlockKind::CustomHostBlock { kind, payload } => {
                budget.charge(kind.len())?;
                budget.charge(payload.len())?;
            }
            _ => {}
        }
        let kind = if let BlockKind::Table { columns: keys } = kind {
            let keys = &keys[columns.unwrap_or(0..keys.len())];
            if keys.len() > budget.max_blocks {
                return Err(DocError::Clipboard);
            }
            for key in keys {
                budget.charge(key.len())?;
            }
            BlockKind::Table {
                columns: keys.to_vec(),
            }
        } else {
            kind.clone()
        };
        Ok(Block {
            kind,
            attrs: self.attrs().clone(),
            content: self.fragment(range, budget)?,
            children: vec![],
        })
    }
    /// Number of structural records including this block.
    pub fn subtree_len(&self) -> u64 {
        1 + self
            .children_root
            .as_ref()
            .map_or(0, |p| p.sum.total_blocks)
    }
}
impl DocState {
    /// Export all subtrees including folded descendants without document identities.
    pub fn export_blocks(&self) -> Vec<Block> {
        self.export_blocks_bounded(DecodeLimits::UNBOUNDED).unwrap()
    }
    /// Copy a forest within raw byte and block limits, including folded content.
    pub fn export_blocks_bounded(&self, mut budget: DecodeLimits) -> Result<Vec<Block>> {
        if self.total_blocks() > budget.max_blocks as u64 {
            return Err(DocError::Clipboard);
        }
        self.root_ids()
            .into_iter()
            .map(|id| self.export_block(id, &mut budget))
            .collect()
    }
    // Recursion is bounded by the validated document depth (at most 64).
    fn export_block(&self, id: RichBlockId, budget: &mut DecodeLimits) -> Result<Block> {
        let node = self.block_by_id(id)?;
        let mut block = node.shell(0..node.end(), budget, None)?;
        for i in 0..node.child_count() {
            block.children.push(
                self.export_block(self.child(ParentId::Block(id), i).ok_or(Schema)?, budget)?,
            );
        }
        Ok(block)
    }
    /// Copy in structural order. Partial tables retain only the bounding grid
    /// of the row-major selection, with uncovered corners left empty.
    pub fn extract_selection(&self, selection: &DocSelection) -> Result<DocSlice> {
        self.extract_selection_bounded(selection, DecodeLimits::UNBOUNDED)
    }
    /// Copy a range while checking each selected payload before materialization.
    pub fn extract_selection_bounded(
        &self,
        selection: &DocSelection,
        mut budget: DecodeLimits,
    ) -> Result<DocSlice> {
        let (a, b) = match selection {
            DocSelection::Blocks(ids) => {
                return self
                    .selection_roots(ids)?
                    .into_iter()
                    .map(|(_, id)| self.export_block(id, &mut budget))
                    .collect::<Result<_>>()
                    .map(DocSlice::Blocks);
            }
            DocSelection::Text(a, b) => self.ordered_points(*a, *b)?,
        };
        let first = self.block_by_id(a.block)?;
        if a.block == b.block {
            if first.kind.atomic() && a.offset != b.offset {
                return Ok(DocSlice::Blocks(vec![
                    self.export_block(a.block, &mut budget)?,
                ]));
            }
            return Ok(DocSlice::Inline(Arc::new(
                first.fragment(a.offset..b.offset, &mut budget)?,
            )));
        }
        let mut edges = SliceEdges::default();
        let mut cursor = self.fragment_start(a)?;
        let stop = self.structural_rank(b.block)?;
        let mut blocks = Vec::new();
        // Only shells containing the end or starting the selection need to
        // stay open. Complete interior subtrees can be copied in one visit.
        let mut open: Vec<(u64, Block)> = vec![];
        while cursor <= stop {
            let id = self.block_at_rank(cursor).ok_or(Schema)?;
            let node = self.block_by_id(id)?;
            let after = cursor + node.subtree_len();
            let out = open
                .last_mut()
                .map_or(&mut blocks, |(_, p)| &mut p.children);
            if matches!(node.kind(), BlockKind::Table { .. }) {
                out.push(self.copy_grid(node, a, b, &mut edges, &mut budget)?);
                cursor = after;
            } else if id != a.block && after <= stop {
                out.push(self.export_block(id, &mut budget)?);
                cursor = after;
            } else {
                let from = if id == a.block { a.offset } else { 0 };
                let to = if id == b.block { b.offset } else { node.end() };
                if !node.kind.atomic() || from < to {
                    let shell = node.shell(from..to, &mut budget, None)?;
                    if node.child_count() > 0 && !node.kind.folded() && cursor < stop {
                        open.push((after, shell));
                    } else {
                        out.push(shell)
                    }
                }
                cursor = if node.kind.folded() {
                    after
                } else {
                    cursor + 1
                };
            }
            while open
                .last()
                .is_some_and(|(end, _)| cursor >= *end || cursor > stop)
            {
                let (_, block) = open.pop().unwrap();
                open.last_mut()
                    .map_or(&mut blocks, |(_, p)| &mut p.children)
                    .push(block);
            }
        }
        let (first, last) = SliceEdges::boundaries(&blocks);
        edges.open_start = SliceEdges::open(first);
        edges.open_end = SliceEdges::open(last);
        Ok(DocSlice::Fragment(blocks, edges))
    }
    fn fragment_start(&self, a: DocPoint) -> Result<u64> {
        let kind = self.block_by_id(a.block)?.kind();
        if *kind == BlockKind::TableCell {
            let ParentId::Block(row) = self.parent_of(a.block)? else {
                return Err(Schema);
            };
            let ParentId::Block(table) = self.parent_of(row)? else {
                return Err(Schema);
            };
            return self.structural_rank(table);
        }
        Ok(self.structural_rank(a.block)? + u64::from(kind.atomic() && a.offset == 1))
    }
    fn grid_range(
        &self,
        table: &BlockNode,
        a: DocPoint,
        b: DocPoint,
        edges: &mut SliceEdges,
    ) -> Result<GridRange> {
        let BlockKind::Table { columns } = table.kind() else {
            return Err(Schema);
        };
        let position = |id| -> Result<Option<(usize, usize)>> {
            if let ParentId::Block(row) = self.parent_of(id)?
                && self.parent_of(row)? == ParentId::Block(table.id)
            {
                return Ok(Some((self.sibling_index(row)?, self.sibling_index(id)?)));
            }
            Ok(None)
        };
        let start = position(a.block)?.unwrap_or((0, 0));
        let end = position(b.block)?.unwrap_or((table.child_count() - 1, columns.len() - 1));
        let cols = if start.0 == end.0 {
            start.1..end.1 + 1
        } else {
            0..columns.len()
        };
        edges.leading_cells += start.1 - cols.start;
        edges.trailing_cells += cols.end - end.1 - 1;
        Ok(GridRange { start, end, cols })
    }
    fn copy_grid(
        &self,
        table: &BlockNode,
        a: DocPoint,
        b: DocPoint,
        edges: &mut SliceEdges,
        budget: &mut DecodeLimits,
    ) -> Result<Block> {
        let GridRange { start, end, cols } = self.grid_range(table, a, b, edges)?;
        let mut grid = table.shell(0..0, budget, Some(cols.clone()))?;
        for i in start.0..=end.0 {
            let row = self.child(ParentId::Block(table.id), i).ok_or(Schema)?;
            let mut line = self.block_by_id(row)?.shell(0..0, budget, None)?;
            for j in cols.clone() {
                if (i, j) < start || (i, j) > end {
                    budget.block()?;
                    line.children.push(Block::new(BlockKind::TableCell, ""));
                    continue;
                }
                let cell = self.child(ParentId::Block(row), j).ok_or(Schema)?;
                let n = self.block_by_id(cell)?;
                let from = if cell == a.block { a.offset } else { 0 };
                let to = if cell == b.block { b.offset } else { n.end() };
                line.children.push(n.shell(from..to, budget, None)?);
            }
            grid.children.push(line);
        }
        Ok(grid)
    }
}
