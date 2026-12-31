use super::*;
use index::PersistentMap;
use std::cmp::Ordering;

/// Reverse edge of a live sibling page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageParent {
    /// Internal sibling page.
    Page(PageId),
    /// Terminating child list owner.
    Owner(ParentId),
}
/// Virtual layout location independent of structural rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibleRowLoc {
    /// Independently measured row.
    VirtualRow(u64),
    /// Cell sharing a row.
    OwnedByRow {
        /// Virtual row.
        row: u64,
        /// Zero-based column.
        col: usize,
    },
    /// A grid shell contributes only its children.
    ZeroRowShell {
        /// First row in the grid.
        first_row: u64,
        /// Number of grid rows.
        row_count: u64,
    },
    /// Folded ancestor.
    HiddenInCollapsed,
}
#[derive(Debug, Default, Copy, Clone)]
pub(crate) struct Summary {
    pub direct_children: u64,
    pub total_blocks: u64,
    pub visible_rows: u64,
    pub subtree_height: u16,
    native_utf8_len: u64,
    native_utf16_len: u64,
    leaves: u64,
    pub invalid_list_child: bool,
}
impl Summary {
    fn append(&mut self, b: Self) -> Result<()> {
        let sep = u64::from(self.leaves > 0 && b.leaves > 0);
        self.direct_children = add(self.direct_children, b.direct_children)?;
        self.total_blocks = add(self.total_blocks, b.total_blocks)?;
        self.visible_rows = add(self.visible_rows, b.visible_rows)?;
        self.subtree_height = self.subtree_height.max(b.subtree_height);
        self.native_utf8_len = add(add(self.native_utf8_len, sep)?, b.native_utf8_len)?;
        self.native_utf16_len = add(add(self.native_utf16_len, sep)?, b.native_utf16_len)?;
        self.leaves = add(self.leaves, b.leaves)?;
        self.invalid_list_child |= b.invalid_list_child;
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub(crate) enum Body {
    Inline(Arc<InlineContent>),
    Code(Rope),
}
impl Body {
    pub fn new(k: &BlockKind, c: InlineContent) -> Self {
        if k.code() {
            Self::Code(match c.storage() {
                BlockText::Rope(r) => (**r).clone(),
                BlockText::Compact(s) => Rope::from_text(s),
            })
        } else {
            Self::Inline(Arc::new(c))
        }
    }
}
/// Immutable block record. Placement lives exclusively in the page index.
#[derive(Debug, Clone)]
pub struct BlockNode {
    pub(crate) id: RichBlockId,
    pub(crate) kind: Arc<BlockKind>,
    pub(crate) attrs: Arc<std::collections::BTreeMap<SmolStr, String>>,
    pub(crate) body: Body,
    pub(crate) content_stamp: u64,
    pub(crate) children_root: List,
}
impl BlockNode {
    /// Stable identity.
    pub fn id(&self) -> RichBlockId {
        self.id
    }
    /// Semantic type and attributes.
    pub fn kind(&self) -> &BlockKind {
        &self.kind
    }
    /// Application attributes.
    pub fn attrs(&self) -> &std::collections::BTreeMap<SmolStr, String> {
        &self.attrs
    }
    /// Monotone content generation.
    pub fn content_stamp(&self) -> u64 {
        self.content_stamp
    }
    /// Borrow a shared source rope.
    pub fn code(&self) -> Option<&Rope> {
        if let Body::Code(r) = &self.body {
            Some(r)
        } else {
            None
        }
    }
    /// Rich header or body, when supported.
    pub fn inline(&self) -> Option<&InlineContent> {
        match &self.body {
            Body::Inline(i) if self.kind.editable() && !self.kind.atomic() => Some(i),
            _ => None,
        }
    }
    /// Materialize body text, excluding the atomic block placeholder.
    pub fn text(&self) -> String {
        match &self.body {
            Body::Inline(c) => c.text(),
            Body::Code(r) => r.to_string(),
        }
    }
    /// Logical end, in bytes for text and units for atomic blocks.
    pub fn end(&self) -> usize {
        if self.kind.atomic() {
            1
        } else {
            match &self.body {
                Body::Inline(c) => c.len(),
                Body::Code(r) => r.len_bytes(),
            }
        }
    }
    /// Number of direct children.
    pub fn child_count(&self) -> usize {
        count(&self.children_root)
    }
    /// Maximum descendant distance.
    pub fn subtree_height(&self) -> u16 {
        self.children_root.as_ref().map_or(0, |p| {
            p.sum
                .subtree_height
                .checked_add(1)
                .expect("validated depth")
        })
    }
    pub(crate) fn boundary(&self, p: usize) -> bool {
        self.kind.editable()
            && p <= self.end()
            && (self.kind.atomic()
                || match &self.body {
                    Body::Inline(i) => i.valid(p, true),
                    Body::Code(r) => r.snap_grapheme_floor(p) == p,
                })
    }
    fn units(&self, p: usize) -> Result<(u64, u64)> {
        if self.kind.atomic() {
            return Ok((3 * p as u64, p as u64));
        }
        let n = match &self.body {
            Body::Inline(i) => i.utf16(p)?,
            Body::Code(r) if p == r.len_bytes() => r.len_utf16(),
            Body::Code(r) => r.byte_to_utf16(p).map_err(|_| InvalidBoundary)?,
        };
        Ok((p as u64, n as u64))
    }
    fn own(&self) -> Result<Summary> {
        let (native_utf8_len, native_utf16_len) = self.units(self.end())?;
        Ok(Summary {
            direct_children: 1,
            total_blocks: 1,
            visible_rows: u64::from(!matches!(
                self.kind.as_ref(),
                BlockKind::Table { .. } | BlockKind::TableCell
            )),
            leaves: u64::from(self.kind.editable()),
            native_utf8_len,
            native_utf16_len,
            ..Summary::default()
        })
    }
    fn summary(&self) -> Result<Summary> {
        let mut s = self.own()?;
        if let Some(p) = &self.children_root {
            let mut children = p.sum;
            if self.kind.folded() {
                children.visible_rows = 0;
                children.leaves = 0;
                children.native_utf8_len = 0;
                children.native_utf16_len = 0;
            }
            s.append(children)?;
            s.subtree_height = children
                .subtree_height
                .checked_add(1)
                .ok_or(CapacityExhausted)?;
            s.direct_children = 1;
        }
        s.invalid_list_child = !self.kind.list_child();
        Ok(s)
    }
}

type Page = Arc<OrderPage>;
pub(crate) type List = Option<Page>;
pub(crate) fn count(list: &List) -> usize {
    list.as_ref().map_or(0, |p| p.sum.direct_children as usize)
}
#[derive(Debug, Clone)]
enum Edge {
    Branch(Page),
    Leaf(Arc<BlockNode>),
}
impl Edge {
    fn sum(&self) -> Result<Summary> {
        match self {
            Self::Branch(p) => Ok(p.sum),
            Self::Leaf(n) => n.summary(),
        }
    }
    fn page(&self) -> &Page {
        let Self::Branch(p) = self else {
            unreachable!()
        };
        p
    }
}
/// Persistent B+ page. Leaf entries share the exact records in the block map.
#[derive(Debug)]
pub struct OrderPage {
    id: PageId,
    level: u8,
    edges: Vec<Edge>,
    pub(crate) retained_bytes: usize,
    pub(crate) page_bytes: usize,
    pub(crate) sum: Summary,
}
impl OrderPage {
    /// Number of child identities represented by this page.
    pub fn child_count(&self) -> u64 {
        self.sum.direct_children
    }
    /// Resolve a retained direct child without scanning its siblings.
    pub fn child(&self, index: u64) -> Option<RichBlockId> {
        Some(self.seek(index, |s| s.direct_children)?.0.id)
    }
    /// Logical identity retained across path copies.
    pub fn id(&self) -> PageId {
        self.id
    }
    fn seek(&self, mut i: u64, weight: fn(Summary) -> u64) -> Option<(&Arc<BlockNode>, u64)> {
        let mut page = self;
        'outer: loop {
            for e in &page.edges {
                let n = weight(e.sum().ok()?);
                if i < n {
                    match e {
                        Edge::Leaf(b) => return Some((b, i)),
                        Edge::Branch(p) => {
                            page = p;
                            continue 'outer;
                        }
                    }
                }
                i -= n;
            }
            return None;
        }
    }
}
/// Counts actual writes in the last candidate.
#[derive(Default, Clone, Copy, Debug)]
#[non_exhaustive]
pub struct MutationStats {
    /// Pages created or path copied.
    pub pages: u64,
    /// Changed leaf memberships, including new blocks.
    pub block_loc_writes: u64,
    /// Changed reverse edges.
    pub parent_writes: u64,
    /// Removed reverse edges.
    pub retired_pages: u64,
}
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counters {
    pub next_block_id: u64,
    pub next_page_id: u64,
    pub next_content_stamp: u64,
}
fn allocate(counter: &mut u64) -> Result<NonZeroU64> {
    *counter = add(*counter, 1)?;
    NonZeroU64::new(*counter).ok_or(CapacityExhausted)
}
impl Counters {
    pub fn block(&mut self) -> Result<RichBlockId> {
        allocate(&mut self.next_block_id).map(RichBlockId)
    }
    pub fn stamp(&mut self) -> Result<u64> {
        allocate(&mut self.next_content_stamp).map(NonZeroU64::get)
    }
}
/// An immutable, version-consistent document snapshot.
#[derive(Debug, Clone)]
pub struct DocState {
    // Logical content identity survives re-publication with fresh counters.
    pub(crate) version: Arc<()>,
    pub(crate) doc_id: DocumentId,
    pub(crate) schema: DocumentSchema,
    pub(crate) revision: u64,
    pub(crate) root_page: Page,
    pub(crate) blocks: PersistentMap<RichBlockId, Arc<BlockNode>>,
    page_parents: PersistentMap<PageId, PageParent>,
    block_loc: PersistentMap<RichBlockId, PageId>,
    pub(crate) counters: Counters,
    pub(crate) stats: MutationStats,
}
const FANOUT: usize = 32;
// Both products and endpoints are bounded by total even on 32-bit targets.
fn page_bounds(total: usize, pages: usize, index: usize) -> Range<usize> {
    let base = total / pages;
    let rem = total % pages;
    let start = index * base + index.min(rem);
    start..start + base + usize::from(index < rem)
}
type Path = SmallVec<[PageId; 16]>;
const _: () = assert!(size_of::<Path>() < 192 && size_of::<(Page, usize, Summary)>() < 128);
impl DocState {
    pub(crate) fn empty(doc_id: DocumentId, schema: DocumentSchema) -> Self {
        Self {
            version: Arc::new(()),
            doc_id,
            schema,
            revision: 0,
            root_page: Arc::new(OrderPage {
                id: PageId(NonZeroU64::MIN),
                level: 0,
                edges: vec![],
                retained_bytes: 0,
                page_bytes: 0,
                sum: Summary::default(),
            }),
            blocks: Default::default(),
            page_parents: Default::default(),
            block_loc: Default::default(),
            counters: Default::default(),
            stats: Default::default(),
        }
    }
    /// Host document identity.
    pub fn doc_id(&self) -> DocumentId {
        self.doc_id
    }
    /// Active schema identity.
    pub fn schema_id(&self) -> SchemaId {
        self.schema.id
    }
    /// Monotone published revision.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Last transaction diagnostics.
    pub fn stats(&self) -> MutationStats {
        self.stats
    }
    /// Number of all structural nodes, including hidden nodes.
    pub fn total_blocks(&self) -> u64 {
        self.root_page.sum.total_blocks
    }
    /// Projected row count.
    pub fn visible_row_count(&self) -> u64 {
        self.root_page.sum.visible_rows
    }
    /// Projected byte count including separators.
    pub fn native_utf8_len(&self) -> u64 {
        self.root_page.sum.native_utf8_len
    }
    /// Projected UTF-16 length including separators.
    pub fn native_utf16_len(&self) -> u64 {
        self.root_page.sum.native_utf16_len
    }
    /// Look up a live record.
    pub fn block_by_id(&self, id: RichBlockId) -> Result<&BlockNode> {
        self.blocks.get(id).map(Arc::as_ref).ok_or(MissingBlock)
    }
    pub(crate) fn list(&self, parent: ParentId) -> Result<List> {
        Ok(match parent {
            ParentId::Root => Some(self.root_page.clone()),
            ParentId::Block(id) => self.block_by_id(id)?.children_root.clone(),
        })
    }
    /// Number of siblings in a child list.
    pub fn child_count(&self, parent: ParentId) -> Result<usize> {
        Ok(count(&self.list(parent)?))
    }
    /// Direct child, independent of folding.
    pub fn child(&self, parent: ParentId, index: usize) -> Option<RichBlockId> {
        Some(
            self.list(parent)
                .ok()??
                .seek(index as u64, |s| s.direct_children)?
                .0
                .id,
        )
    }
    /// Collect direct root identities in document order in one pass over sibling pages.
    pub fn root_ids(&self) -> Vec<RichBlockId> {
        fn collect(page: &OrderPage, ids: &mut Vec<RichBlockId>) {
            for edge in &page.edges {
                match edge {
                    Edge::Branch(p) => collect(p, ids),
                    Edge::Leaf(n) => ids.push(n.id),
                }
            }
        }
        let mut ids = Vec::with_capacity(self.root_page.child_count() as usize);
        collect(&self.root_page, &mut ids);
        ids
    }
    /// Structural lookup by pre-order rank.
    pub fn block_at_rank(&self, mut rank: u64) -> Option<RichBlockId> {
        let mut page = &self.root_page;
        loop {
            let (n, rest) = page.seek(rank, |s| s.total_blocks)?;
            if rest == 0 {
                return Some(n.id);
            }
            rank = rest - 1;
            page = n.children_root.as_ref()?;
        }
    }
    /// Forward row lookup through immutable edges only.
    pub fn row_at_visible_index(&self, mut row: u64) -> Option<RichBlockId> {
        let mut page = &self.root_page;
        loop {
            let (n, rest) = page.seek(row, |s| s.visible_rows)?;
            let own = n.own().ok()?.visible_rows;
            if rest < own {
                return Some(n.id);
            }
            row = rest - own;
            page = n.children_root.as_ref()?;
        }
    }
    fn path(&self, id: RichBlockId) -> Result<(ParentId, Path)> {
        let mut page = *self.block_loc.get(id).ok_or(MissingBlock)?;
        let mut path = Path::new();
        loop {
            path.push(page);
            match *self.page_parents.get(page).ok_or(MissingBlock)? {
                PageParent::Page(p) => page = p,
                PageParent::Owner(parent) => return Ok((parent, path)),
            }
        }
    }
    /// Immediate structural owner.
    pub fn parent_of(&self, id: RichBlockId) -> Result<ParentId> {
        Ok(self.path(id)?.0)
    }
    fn prefix(&self, id: RichBlockId) -> Result<(ParentId, Summary)> {
        let (parent, mut path) = self.path(id)?;
        let mut page = self.list(parent)?.ok_or(MissingBlock)?;
        let mut sum = Summary::default();
        'walk: loop {
            if path.pop() != Some(page.id) {
                return Err(MissingBlock);
            }
            for e in &page.edges {
                match e {
                    Edge::Leaf(n) if n.id == id => return Ok((parent, sum)),
                    Edge::Branch(p) if path.last() == Some(&p.id) => {
                        page = p.clone();
                        continue 'walk;
                    }
                    _ => sum.append(e.sum()?)?,
                }
            }
            return Err(MissingBlock);
        }
    }
    /// Zero-based direct sibling index.
    pub fn sibling_index(&self, id: RichBlockId) -> Result<usize> {
        Ok(self.prefix(id)?.1.direct_children as usize)
    }
    fn preceding(&self, mut id: RichBlockId) -> Result<(Summary, bool)> {
        let mut sum = Summary::default();
        let mut hidden = false;
        loop {
            let (parent, mut before) = self.prefix(id)?;
            before.append(sum)?;
            sum = before;
            let ParentId::Block(p) = parent else {
                return Ok((sum, hidden));
            };
            let owner = self.block_by_id(p)?;
            hidden |= owner.kind.folded();
            let mut own = owner.own()?;
            own.append(sum)?;
            sum = own;
            id = p;
        }
    }
    // The nearest surviving caret must be reachable in editable order. A
    // folded owner hides every child gap, including complete table grids.
    pub(crate) fn editable_gap(&self, parent: ParentId, i: usize) -> Result<DocPoint> {
        let mut owner = parent;
        let mut header = None;
        while let ParentId::Block(id) = owner {
            let node = self.block_by_id(id)?;
            if node.kind.folded() {
                header = Some(DocPoint::new(id, node.end()))
            }
            owner = self.parent_of(id)?;
        }
        if let Some(point) = header {
            return Ok(point);
        }
        if let Some(next) = self.child(parent, i) {
            let index = self.preceding(next)?.0.leaves;
            return Ok(DocPoint::new(self.editable_at(index).ok_or(Schema)?.id, 0));
        }
        if let Some(prev) = i.checked_sub(1).and_then(|j| self.child(parent, j)) {
            let after = add(
                self.preceding(prev)?.0.leaves,
                self.block_by_id(prev)?.summary()?.leaves,
            )?;
            let node = self
                .editable_at(after.checked_sub(1).ok_or(Schema)?)
                .ok_or(Schema)?;
            return Ok(DocPoint::new(node.id, node.end()));
        }
        let ParentId::Block(id) = parent else {
            return Err(Schema);
        };
        Ok(DocPoint::new(id, self.block_by_id(id)?.end()))
    }
    /// Pre-order rank over all structural nodes.
    pub fn structural_rank(&self, id: RichBlockId) -> Result<u64> {
        Ok(self.preceding(id)?.0.total_blocks)
    }
    /// Strict structural order.
    pub fn compare_order(&self, a: RichBlockId, b: RichBlockId) -> Result<Ordering> {
        Ok(self.structural_rank(a)?.cmp(&self.structural_rank(b)?))
    }
    /// Virtual location, including non-row shells and folded descendants.
    pub fn visible_row_of(&self, id: RichBlockId) -> Result<VisibleRowLoc> {
        let (s, hidden) = self.preceding(id)?;
        if hidden {
            return Ok(VisibleRowLoc::HiddenInCollapsed);
        }
        let n = self.block_by_id(id)?;
        let row = s.visible_rows;
        Ok(match n.kind.as_ref() {
            BlockKind::Table { .. } => VisibleRowLoc::ZeroRowShell {
                first_row: row,
                row_count: n.child_count() as u64,
            },
            BlockKind::TableCell => VisibleRowLoc::OwnedByRow {
                row: row.checked_sub(1).ok_or(Schema)?,
                col: self.sibling_index(id)?,
            },
            _ => VisibleRowLoc::VirtualRow(row),
        })
    }
    /// Contiguous virtual rows occupied by a subtree, excluding folded descendants.
    pub fn visible_subtree_rows(&self, id: RichBlockId) -> Result<Range<usize>> {
        let (before, hidden) = self.preceding(id)?;
        let start = before.visible_rows as usize;
        let len = if hidden {
            0
        } else {
            self.block_by_id(id)?.summary()?.visible_rows as usize
        };
        Ok(start..start + len)
    }
    /// Native projection bound to this exact snapshot.
    pub fn native_text(&self) -> NativeTextProjection<'_> {
        NativeTextProjection(self)
    }
    /// Number of visible editable fragments.
    pub fn editable_count(&self) -> u64 {
        self.root_page.sum.leaves
    }
    /// Row-major editable fragment, including atomic blocks.
    pub fn editable_at(&self, mut index: u64) -> Option<&BlockNode> {
        let mut page = &self.root_page;
        loop {
            let (n, rest) = page.seek(index, |s| s.leaves)?;
            let own = u64::from(n.kind.editable());
            if rest < own {
                return Some(n);
            }
            index = rest - own;
            page = n.children_root.as_ref()?;
        }
    }
    pub(crate) fn depth(&self, mut parent: ParentId) -> Result<u16> {
        let mut depth = 0u16;
        while let ParentId::Block(p) = parent {
            depth = depth.checked_add(1).ok_or(CapacityExhausted)?;
            parent = self.parent_of(p)?;
        }
        Ok(depth)
    }
}
#[derive(Clone, Copy)]
enum NativeUnit {
    Byte,
    Utf16,
}
impl NativeUnit {
    fn len(self, sum: Summary) -> u64 {
        match self {
            Self::Byte => sum.native_utf8_len,
            Self::Utf16 => sum.native_utf16_len,
        }
    }
}
fn utf16_byte_offset(n: &BlockNode, mut units: usize) -> Result<usize> {
    let rope = match &n.body {
        Body::Code(r) => r,
        Body::Inline(i) => match i.storage() {
            BlockText::Rope(r) => r.as_ref(),
            BlockText::Compact(text) => {
                for (byte, ch) in text.char_indices() {
                    if units == 0 {
                        return Ok(byte);
                    }
                    units = units.checked_sub(ch.len_utf16()).ok_or(InvalidBoundary)?;
                }
                return (units == 0).then_some(text.len()).ok_or(InvalidBoundary);
            }
        },
    };
    rope.utf16_to_byte(units).map_err(|_| InvalidBoundary)
}
/// Linear native text with one LF between successive fragments.
#[derive(Debug)]
pub struct NativeTextProjection<'a>(&'a DocState);
impl NativeTextProjection<'_> {
    /// Resolve a UTF-8 gap in the native projection. The two sides of a
    /// separator resolve to the previous fragment's end and the next start.
    pub fn point_at_utf8(&self, utf8_offset: u64) -> Result<DocPoint> {
        self.point_at(utf8_offset, NativeUnit::Byte)
    }
    /// Resolve a UTF-16 gap, rejecting split surrogate pairs and graphemes.
    pub fn point_at_utf16(&self, utf16_offset: u64) -> Result<DocPoint> {
        self.point_at(utf16_offset, NativeUnit::Utf16)
    }
    fn point_at(&self, mut offset: u64, unit: NativeUnit) -> Result<DocPoint> {
        let mut page = &self.0.root_page;
        if offset > unit.len(page.sum) {
            return Err(InvalidBoundary);
        }
        // Each nonempty run owns its end gap. Crossing it consumes exactly
        // one LF. Shells have no leading delimiter of their own.
        'descend: loop {
            for edge in &page.edges {
                let sum = edge.sum()?;
                if sum.leaves == 0 {
                    continue;
                }
                let len = unit.len(sum);
                if offset > len {
                    offset -= len + 1;
                    continue;
                }
                match edge {
                    Edge::Branch(next) => page = next,
                    Edge::Leaf(n) => {
                        if n.kind.editable() {
                            let own = unit.len(n.own()?);
                            if offset <= own {
                                let byte = if n.kind.atomic() {
                                    if offset != 0 && offset != own {
                                        return Err(InvalidBoundary);
                                    }
                                    usize::from(offset != 0)
                                } else {
                                    let local =
                                        usize::try_from(offset).map_err(|_| InvalidBoundary)?;
                                    match unit {
                                        NativeUnit::Byte => local,
                                        NativeUnit::Utf16 => utf16_byte_offset(n, local)?,
                                    }
                                };
                                if !n.boundary(byte) {
                                    return Err(InvalidBoundary);
                                }
                                return Ok(DocPoint::new(n.id, byte));
                            }
                            offset -= own + 1;
                        }
                        page = n.children_root.as_ref().ok_or(InvalidBoundary)?;
                    }
                }
                continue 'descend;
            }
            return Err(InvalidBoundary);
        }
    }
    /// Absolute UTF-8 and UTF-16 coordinates for a visible editing point.
    pub fn offsets(&self, point: DocPoint) -> Result<(u64, u64)> {
        let node = self.0.block_by_id(point.block)?;
        let (s, hidden) = self.0.preceding(point.block)?;
        if hidden || !node.boundary(point.offset) {
            return Err(InvalidBoundary);
        }
        let (a, b) = node.units(point.offset)?;
        let sep = u64::from(s.leaves > 0);
        Ok((
            add(add(s.native_utf8_len, sep)?, a)?,
            add(add(s.native_utf16_len, sep)?, b)?,
        ))
    }
}
impl std::fmt::Display for NativeTextProjection<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for i in 0..self.0.editable_count() {
            if i != 0 {
                writeln!(f)?
            }
            let n = self.0.editable_at(i).ok_or(std::fmt::Error)?;
            if n.kind.atomic() {
                write!(f, "{OBJECT}")?
            } else {
                f.write_str(&n.text())?
            }
        }
        Ok(())
    }
}

impl DocState {
    fn link(&mut self, id: PageId, parent: PageParent) {
        if self.page_parents.get(id) != Some(&parent) {
            self.page_parents.set(id, parent);
            self.stats.parent_writes += 1
        }
    }
    fn retire(&mut self, id: PageId) {
        self.page_parents.remove(id);
        self.stats.retired_pages += 1;
    }
    pub(crate) fn own_list(&mut self, list: &List, owner: ParentId) {
        if let Some(p) = list {
            self.link(p.id, PageParent::Owner(owner))
        }
    }
    fn page(&mut self, level: u8, edges: Vec<Edge>, reuse: Option<PageId>) -> Result<Page> {
        debug_assert!(!edges.is_empty() && edges.len() <= FANOUT);
        let id = match reuse {
            Some(id) => id,
            None => PageId(allocate(&mut self.counters.next_page_id)?),
        };
        // Keep history charging independent of the size of a wrapped range.
        let mut retained_bytes =
            size_of::<OrderPage>() + 2 * size_of::<usize>() + edges.capacity() * size_of::<Edge>();
        let mut page_bytes = retained_bytes;
        let mut sum = Summary::default();
        for edge in &edges {
            let nested = match edge {
                Edge::Branch(p) => Some(p),
                Edge::Leaf(n) => n.children_root.as_ref(),
            };
            if let Some(p) = nested {
                page_bytes = page_bytes.saturating_add(p.page_bytes);
            }
            retained_bytes = retained_bytes.saturating_add(match edge {
                Edge::Branch(p) => p.retained_bytes,
                Edge::Leaf(n) => n.subtree_bytes(),
            });
            sum.append(edge.sum()?)?;
            match edge {
                Edge::Branch(p) => self.link(p.id, PageParent::Page(id)),
                Edge::Leaf(b) => {
                    if self.block_loc.get(b.id) != Some(&id) {
                        self.block_loc.set(b.id, id);
                        self.stats.block_loc_writes += 1
                    }
                }
            }
        }
        self.stats.pages += 1;
        Ok(Arc::new(OrderPage {
            id,
            level,
            edges,
            retained_bytes,
            page_bytes,
            sum,
        }))
    }
    pub(crate) fn build(&mut self, nodes: Vec<Arc<BlockNode>>) -> Result<List> {
        if nodes.is_empty() {
            return Ok(None);
        }
        let mut edges: Vec<_> = nodes.into_iter().map(Edge::Leaf).collect();
        let mut level = 0;
        while edges.len() > FANOUT {
            let n = edges.len();
            let pages = n.div_ceil(FANOUT);
            let mut upper = Vec::with_capacity(pages);
            for i in 0..pages {
                upper.push(Edge::Branch(self.page(
                    level,
                    edges[page_bounds(n, pages, i)].to_vec(),
                    None,
                )?))
            }
            edges = upper;
            level += 1;
        }
        self.page(level, edges, None).map(Some)
    }
    // Repack at most two boundary pages. Keep both logical IDs on redistribution.
    fn pack(
        &mut self,
        level: u8,
        mut edges: Vec<Edge>,
        left: PageId,
        right: Option<PageId>,
    ) -> Result<Vec<Edge>> {
        if edges.len() <= FANOUT {
            if let Some(id) = right {
                self.retire(id)
            }
            return Ok(vec![Edge::Branch(self.page(level, edges, Some(left))?)]);
        }
        let tail = edges.split_off(edges.len() / 2);
        Ok(vec![
            Edge::Branch(self.page(level, edges, Some(left))?),
            Edge::Branch(self.page(level, tail, right)?),
        ])
    }
    fn stitch(&mut self, a: Page, b: Page) -> Result<Vec<Edge>> {
        match a.level.cmp(&b.level) {
            Ordering::Equal => {
                if a.edges.len() >= FANOUT / 2 && b.edges.len() >= FANOUT / 2 {
                    return Ok(vec![Edge::Branch(a), Edge::Branch(b)]);
                }
                let mut edges = a.edges.clone();
                edges.extend_from_slice(&b.edges);
                self.pack(a.level, edges, a.id, Some(b.id))
            }
            Ordering::Greater => {
                let mut edges = a.edges.clone();
                let last = edges.pop().unwrap();
                edges.extend(self.stitch(last.page().clone(), b)?);
                self.pack(a.level, edges, a.id, None)
            }
            Ordering::Less => {
                let mut edges = self.stitch(a, b.edges[0].page().clone())?;
                edges.extend_from_slice(&b.edges[1..]);
                self.pack(b.level, edges, b.id, None)
            }
        }
    }
    pub(crate) fn concat(&mut self, left: List, right: List) -> Result<List> {
        match (left, right) {
            (Some(a), Some(b)) => {
                let level = a.level.max(b.level);
                let edges = self.stitch(a, b)?;
                if edges.len() == 1 {
                    Ok(Some(edges[0].page().clone()))
                } else {
                    self.page(level + 1, edges, None).map(Some)
                }
            }
            (a, b) => Ok(a.or(b)),
        }
    }
    fn fragment(&mut self, level: u8, edges: &[Edge]) -> Result<List> {
        match edges {
            [] => Ok(None),
            [Edge::Branch(p)] => Ok(Some(p.clone())),
            _ => self.page(level, edges.to_vec(), None).map(Some),
        }
    }
    pub(crate) fn split(&mut self, list: List, at: usize) -> Result<(List, List)> {
        let n = count(&list);
        if at > n {
            return Err(InvalidBoundary);
        }
        if at == 0 {
            return Ok((None, list));
        }
        if at == n {
            return Ok((list, None));
        }
        let p = list.unwrap();
        if p.level == 0 {
            return Ok((
                Some(self.page(0, p.edges[..at].to_vec(), Some(p.id))?),
                self.fragment(0, &p.edges[at..])?,
            ));
        }
        self.retire(p.id);
        let mut offset = at;
        for (i, e) in p.edges.iter().enumerate() {
            let len = e.page().sum.direct_children as usize;
            if offset <= len {
                let (a, b) = self.split(Some(e.page().clone()), offset)?;
                let head = self.fragment(p.level, &p.edges[..i])?;
                let tail = self.fragment(p.level, &p.edges[i + 1..])?;
                return Ok((self.concat(head, a)?, self.concat(b, tail)?));
            }
            offset -= len;
        }
        Err(Schema)
    }
    pub(crate) fn cut(&mut self, list: List, r: Range<usize>) -> Result<(List, List, List)> {
        if r.start > r.end {
            return Err(InvalidBoundary);
        }
        let (a, rest) = self.split(list, r.start)?;
        let (middle, b) = self.split(rest, r.len())?;
        Ok((a, middle, b))
    }
    pub(crate) fn splice_pages(&mut self, a: List, mid: List, b: List) -> Result<List> {
        let left = self.concat(a, mid)?;
        self.concat(left, b)
    }
    pub(crate) fn detach(&mut self, list: List, recursive: bool, removed: &mut Vec<RichBlockId>) {
        let Some(page) = list else { return };
        self.retire(page.id);
        for e in &page.edges {
            match e {
                Edge::Branch(p) => self.detach(Some(p.clone()), recursive, removed),
                Edge::Leaf(n) => {
                    removed.push(n.id);
                    self.blocks.remove(n.id);
                    self.block_loc.remove(n.id);
                    if recursive {
                        self.detach(n.children_root.clone(), true, removed)
                    }
                }
            }
        }
    }
    // The subtree was validated and allocated on the live branch. Reuse its
    // forward pages and install only their reverse edges in this snapshot.
    pub(crate) fn index_subtree(&mut self, node: &Arc<BlockNode>, ids: &mut Vec<RichBlockId>) {
        self.blocks.set(node.id, node.clone());
        ids.push(node.id);
        if let Some(root) = &node.children_root {
            self.index_page(root, PageParent::Owner(ParentId::Block(node.id)), ids);
        }
    }
    fn index_page(&mut self, page: &Page, parent: PageParent, ids: &mut Vec<RichBlockId>) {
        self.link(page.id, parent);
        for edge in &page.edges {
            match edge {
                Edge::Branch(child) => self.index_page(child, PageParent::Page(page.id), ids),
                Edge::Leaf(node) => {
                    self.block_loc.set(node.id, page.id);
                    self.stats.block_loc_writes += 1;
                    self.index_subtree(node, ids);
                }
            }
        }
    }
    pub(crate) fn update(&mut self, node: BlockNode) -> Result<()> {
        self.update_shared(Arc::new(node))
    }
    // Rebuild just the reverse path, preserving every leaf ID for content edits.
    pub(crate) fn update_shared(&mut self, mut node: Arc<BlockNode>) -> Result<()> {
        loop {
            let id = node.id;
            let (owner, mut path) = self.path(id)?;
            let mut p = self.list(owner)?.ok_or(MissingBlock)?;
            let mut ancestors = SmallVec::<[(Page, usize); 8]>::new();
            while path.len() > 1 {
                path.pop();
                let i = p
                    .edges
                    .iter()
                    .position(|e| Some(&e.page().id) == path.last())
                    .ok_or(MissingBlock)?;
                ancestors.push((p.clone(), i));
                p = p.edges[i].page().clone();
            }
            let mut edges = p.edges.clone();
            let slot = edges
                .iter_mut()
                .find(|e| matches!(e,Edge::Leaf(b) if b.id==id))
                .ok_or(MissingBlock)?;
            self.own_list(&node.children_root, ParentId::Block(id));
            self.blocks.set(id, node.clone());
            *slot = Edge::Leaf(node);
            p = self.page(0, edges, Some(p.id))?;
            while let Some((parent, i)) = ancestors.pop() {
                let mut edges = parent.edges.clone();
                edges[i] = Edge::Branch(p);
                p = self.page(parent.level, edges, Some(parent.id))?;
            }
            match owner {
                ParentId::Root => {
                    self.root_page = p;
                    return Ok(());
                }
                ParentId::Block(id) => {
                    let mut ancestor = self.block_by_id(id)?.clone();
                    ancestor.children_root = Some(p);
                    node = Arc::new(ancestor);
                }
            }
        }
    }
    pub(crate) fn install(&mut self, owner: ParentId, list: List) -> Result<()> {
        self.own_list(&list, owner);
        match owner {
            ParentId::Root => self.root_page = list.ok_or(Schema)?,
            ParentId::Block(p) => {
                let mut node = self.block_by_id(p)?.clone();
                node.children_root = list;
                self.update(node)?
            }
        }
        Ok(())
    }
    pub(crate) fn admissible(
        &self,
        parent: ParentId,
        k: &BlockKind,
        children: &List,
    ) -> Result<()> {
        if !k.valid() || !k.flow() {
            return Err(Schema);
        }
        if let ParentId::Block(id) = parent {
            let owner = self.block_by_id(id)?.kind();
            if !owner.accepts_flow_child(k) {
                return Err(Schema);
            }
        }
        if let Some(p) = children
            && ((!k.container() && !matches!(k, BlockKind::Table { .. }))
                || (k.list() && p.sum.invalid_list_child))
        {
            return Err(Schema);
        }
        Ok(())
    }
}
impl BlockNode {
    pub(crate) fn subtree_bytes(&self) -> usize {
        self.retained_bytes()
            .saturating_add(self.children_root.as_ref().map_or(0, |p| p.retained_bytes))
    }
    pub(crate) fn retained_bytes(&self) -> usize {
        let extra = match self.kind.as_ref() {
            BlockKind::Callout { tone, icon } => tone.capacity() + icon.capacity(),
            BlockKind::CustomHostBlock { kind, payload } => kind.capacity() + payload.capacity(),
            BlockKind::CodeBlock { language } => language.capacity(),
            BlockKind::Table { columns } => columns
                .iter()
                .map(|s| s.capacity() + size_of::<String>())
                .sum(),
            _ => 0,
        };
        1024 + extra
            + self
                .attrs
                .iter()
                .map(|(k, v)| 64 + k.len() + v.capacity())
                .sum::<usize>()
            + self
                .inline()
                .map_or_else(|| self.end(), InlineContent::bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partitions_do_not_multiply_the_total_by_the_page_index() {
        for (n, pages) in [(370_721, 11_586), (usize::MAX, 11_586)] {
            let mut next = 0;
            for i in 0..pages {
                let r = page_bounds(n, pages, i);
                assert_eq!(r.start, next);
                assert!((n / pages..=n.div_ceil(pages)).contains(&r.len()));
                next = r.end;
            }
            assert_eq!(next, n);
        }
    }
    fn inspect(s: &DocState, page: &Page, edge: PageParent) -> usize {
        assert_eq!(s.page_parents.get(page.id), Some(&edge));
        assert!(page.edges.len() <= FANOUT);
        if matches!(edge, PageParent::Page(_)) {
            assert!(page.edges.len() >= FANOUT / 2)
        }
        let mut pages = 1;
        for e in &page.edges {
            match e {
                Edge::Branch(child) => {
                    assert_eq!(child.level + 1, page.level);
                    pages += inspect(s, child, PageParent::Page(page.id))
                }
                Edge::Leaf(n) => {
                    assert_eq!(page.level, 0);
                    assert_eq!(s.block_loc.get(n.id), Some(&page.id));
                    assert!(Arc::ptr_eq(n, s.blocks.get(n.id).unwrap()));
                    if let Some(root) = &n.children_root {
                        pages += inspect(s, root, PageParent::Owner(ParentId::Block(n.id)))
                    }
                }
            }
        }
        pages
    }
    #[test]
    fn reverse_indexes_contain_exactly_the_reachable_edges() {
        let mut d = RichDocument::new(
            DocumentId(NonZeroU64::MIN),
            DocumentSchema::default(),
            vec![Block::default(); 2049],
        )
        .unwrap();
        let root = ParentId::Root;
        for i in 0..48 {
            let start = (i * 37) % 950;
            let end = 2049 - (i * 53) % 950;
            d.apply(Step::WrapInContainer(root, start..end, BlockKind::Quote))
                .unwrap();
            let wrapped = d.snapshot();
            let id = wrapped.child(root, start).unwrap();
            d.apply(Step::UnwrapContainer(id)).unwrap();
            for s in [&*wrapped, d.state()] {
                let pages = inspect(s, &s.root_page, PageParent::Owner(root));
                assert_eq!(s.page_parents.len(), pages);
                assert_eq!(s.blocks.len() as u64, s.total_blocks());
                assert_eq!(s.blocks.len(), s.block_loc.len());
            }
        }
    }
}
