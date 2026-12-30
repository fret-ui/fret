//! Differential block-document oracle. The reference side uses owned strings,
//! nested vectors, a private ID counter and full snapshots for history.
use ParentId::{Block as Owner, Root};
use fret_rich_doc::*;
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroU64,
    sync::Arc,
};

type Id = RichBlockId;
fn alloc(high: &mut u64) -> Id {
    *high += 1;
    RichBlockId(NonZeroU64::new(*high).unwrap())
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    id: Id,
    kind: BlockKind,
    attrs: BTreeMap<SmolStr, String>,
    text: String,
    marks: Vec<MarkSpan>,
    objects: Vec<(usize, InlineObject)>,
    children: Vec<Node>,
}
impl Node {
    fn import(b: &Block, high: &mut u64) -> Self {
        Self {
            id: alloc(high),
            kind: b.kind.clone(),
            attrs: b.attrs.clone(),
            text: b.content.text(),
            marks: b.content.marks().spans().to_vec(),
            objects: b.content.objects().entries(),
            children: b.children.iter().map(|c| Self::import(c, high)).collect(),
        }
    }
    fn mutate_grid(&mut self, key: usize, high: &mut u64) -> Option<TableMutation> {
        use TableMutation::*;
        let BlockKind::Table { columns } = &mut self.kind else {
            unreachable!()
        };
        let rows = &mut self.children;
        let slot = key / 5;
        Some(match key % 5 {
            0 => {
                let index = slot % (rows.len() + 1);
                let cells = vec![Block::new(BlockKind::TableCell, "אב"); columns.len()];
                let row = Block::new(BlockKind::TableRow, "").with_children(cells.clone());
                rows.insert(index, Self::import(&row, high));
                InsertRow { index, cells }
            }
            1 if rows.len() > 1 => {
                let index = slot % rows.len();
                rows.remove(index);
                DeleteRow { index }
            }
            2 => {
                let index = slot % (columns.len() + 1);
                let column = format!("column-{high}");
                columns.insert(index, column.clone());
                let cells = vec![Block::new(BlockKind::TableCell, "🌱a"); rows.len()];
                for (row, cell) in rows.iter_mut().zip(&cells) {
                    row.children.insert(index, Self::import(cell, high));
                }
                InsertColumn {
                    index,
                    column,
                    cells,
                }
            }
            3 if columns.len() > 1 => {
                let index = slot % columns.len();
                columns.remove(index);
                for row in rows {
                    row.children.remove(index);
                }
                DeleteColumn { index }
            }
            4 => {
                let block = Block::table(vec![vec!["ab", "cd", "🙂"], vec!["e", "f", "g"]]);
                self.kind = block.kind.clone();
                *rows = block
                    .children
                    .iter()
                    .map(|c| Self::import(c, high))
                    .collect();
                ReplaceGrid(Box::new(block))
            }
            _ => return None,
        })
    }
    fn replace(
        &mut self,
        key: usize,
        high: &mut u64,
    ) -> Option<(DocSelection, DocSlice, DocPoint)> {
        let table = table_index(self);
        let (left, rest) = self.children.split_at_mut(table);
        let (grid, right) = rest.split_first_mut().unwrap();
        let (start, end) = match key % 5 {
            0 => {
                let (a, others) = grid.children[0].children.split_first_mut().unwrap();
                (a, others.first_mut()?)
            }
            1 => (left.last_mut().unwrap(), &mut grid.children[0].children[0]),
            2 => (
                grid.children
                    .last_mut()
                    .unwrap()
                    .children
                    .last_mut()
                    .unwrap(),
                &mut right[0],
            ),
            3 => {
                let block = paragraph("paste");
                let old = left[0].id;
                left[0] = Self::import(&block, high);
                return Some((
                    DocSelection::Blocks(vec![old]),
                    DocSlice::Blocks(vec![block]),
                    DocPoint::new(left[0].id, left[0].text.len()),
                ));
            }
            _ => {
                let i = self
                    .children
                    .iter()
                    .position(|n| n.kind == BlockKind::Divider)
                    .unwrap();
                let gap = key % 2;
                let p = DocPoint::new(self.children[i].id, gap);
                self.children
                    .insert(i + gap, Self::import(&paragraph("gap"), high));
                return Some((
                    DocSelection::Text(p, p),
                    DocSlice::text("gap"),
                    DocPoint::new(self.children[i + gap].id, 3),
                ));
            }
        };
        let first = |s: &str| s.chars().next().map_or(0, char::len_utf8);
        let a = DocPoint::new(start.id, first(&start.text));
        let b = DocPoint::new(end.id, first(&end.text));
        let insert = if &start.text[a.offset()..] == "X" {
            "Y"
        } else {
            "X"
        };
        start.text.replace_range(a.offset().., insert);
        end.text.drain(..b.offset());
        let selection = if key.is_multiple_of(2) {
            DocSelection::Text(a, b)
        } else {
            DocSelection::Text(b, a)
        };
        Some((
            selection,
            DocSlice::text(insert),
            DocPoint::new(a.block(), a.offset() + insert.len()),
        ))
    }
    fn height(&self) -> u16 {
        self.children
            .iter()
            .map(|c| c.height() + 1)
            .max()
            .unwrap_or(0)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct RefTree(Vec<Node>);
#[derive(Default)]
struct Traversal {
    order: Vec<Id>,
    rows: Vec<Id>,
    fragments: Vec<(Id, String, bool)>,
}
impl Traversal {
    fn walk(&mut self, s: &DocState, parent: ParentId, nodes: &[Node], hidden: bool) {
        assert_eq!(s.child_count(parent), Ok(nodes.len()));
        for (slot, n) in nodes.iter().enumerate() {
            let id = n.id;
            let actual = s.block_by_id(id).unwrap();
            assert_eq!(actual.kind(), &n.kind);
            assert_eq!(actual.attrs(), &n.attrs);
            assert_eq!(actual.text(), n.text);
            assert_eq!(actual.subtree_height(), n.height());
            assert_eq!(actual.child_count(), n.children.len());
            if let Some(inline) = actual.inline() {
                assert_eq!(inline.marks().spans(), n.marks);
                assert_eq!(inline.objects().entries(), n.objects)
            } else {
                assert!(n.marks.is_empty() && n.objects.is_empty())
            }
            assert_eq!(s.parent_of(id), Ok(parent));
            assert_eq!(s.child(parent, slot), Some(id));
            assert_eq!(s.sibling_index(id), Ok(slot));
            let rank = self.order.len() as u64;
            assert_eq!(s.structural_rank(id), Ok(rank));
            assert_eq!(s.block_at_rank(rank), Some(id));
            if let Some(&prev) = self.order.last() {
                assert!(s.compare_order(prev, id).unwrap().is_lt());
                assert!(s.compare_order(id, prev).unwrap().is_gt())
            }
            self.order.push(id);
            let row = self.rows.len() as u64;
            let loc = if hidden {
                VisibleRowLoc::HiddenInCollapsed
            } else {
                match n.kind {
                    BlockKind::Table { .. } => VisibleRowLoc::ZeroRowShell {
                        first_row: row,
                        row_count: n.children.len() as u64,
                    },
                    BlockKind::TableCell => VisibleRowLoc::OwnedByRow {
                        row: row - 1,
                        col: slot,
                    },
                    _ => {
                        self.rows.push(id);
                        VisibleRowLoc::VirtualRow(row)
                    }
                }
            };
            assert_eq!(s.visible_row_of(id), Ok(loc));
            if !hidden && !matches!(n.kind, BlockKind::Table { .. } | BlockKind::TableRow) {
                self.fragments.push((
                    id,
                    match n.kind {
                        BlockKind::Divider | BlockKind::CustomHostBlock { .. } => "\u{fffc}".into(),
                        _ => n.text.clone(),
                    },
                    matches!(
                        n.kind,
                        BlockKind::Divider | BlockKind::CustomHostBlock { .. }
                    ),
                ))
            }
            self.walk(
                s,
                Owner(id),
                &n.children,
                hidden || matches!(n.kind, BlockKind::Toggle { collapsed: true }),
            );
        }
    }
}
impl RefTree {
    fn check(&self, s: &DocState) {
        let mut scan = Traversal::default();
        scan.walk(s, Root, &self.0, false);
        assert_eq!(s.total_blocks(), scan.order.len() as u64);
        assert_eq!(s.visible_row_count(), scan.rows.len() as u64);
        assert_eq!(s.row_at_visible_index(s.visible_row_count()), None);
        for (i, &id) in scan.rows.iter().enumerate() {
            assert_eq!(s.row_at_visible_index(i as u64), Some(id))
        }
        let mut native = String::new();
        let projection = s.native_text();
        let mut units = 0u64;
        for (i, (id, text, atomic)) in scan.fragments.iter().enumerate() {
            if i > 0 {
                native.push('\n');
                units += 1;
            }
            assert_eq!(s.editable_at(i as u64).unwrap().id(), *id);
            // The only multi-scalar clusters generated here are CRLF and
            // an e followed by a combining acute accent.
            // Count the two coordinate spaces independently of the page summaries.
            for (byte, ch) in text
                .char_indices()
                .map(|(i, c)| (i, Some(c)))
                .chain([(text.len(), None)])
            {
                if ch == Some('\u{301}') || ch == Some('\n') && text[..byte].ends_with('\r') {
                    assert_eq!(
                        projection.point_at_utf8((native.len() + byte) as u64),
                        Err(DocError::InvalidBoundary)
                    );
                    assert_eq!(
                        projection.point_at_utf16(units),
                        Err(DocError::InvalidBoundary)
                    );
                    units += 1;
                    continue;
                }
                let point = DocPoint::new(
                    *id,
                    if *atomic {
                        usize::from(byte != 0)
                    } else {
                        byte
                    },
                );
                let bytes = (native.len() + byte) as u64;
                assert_eq!(projection.offsets(point), Ok((bytes, units)));
                assert_eq!(projection.point_at_utf8(bytes), Ok(point));
                assert_eq!(projection.point_at_utf16(units), Ok(point));
                if let Some(ch) = ch {
                    units += ch.len_utf16() as u64;
                }
            }
            native.push_str(text)
        }
        assert_eq!(s.editable_count(), scan.fragments.len() as u64);
        assert_eq!(s.native_utf8_len(), native.len() as u64);
        assert_eq!(s.native_utf16_len(), native.encode_utf16().count() as u64);
        assert_eq!(s.native_text().to_string(), native)
    }
}
fn quote(text: &str, children: Vec<Block>) -> Block {
    Block::new(BlockKind::Quote, text).with_children(children)
}
fn paragraph(text: &str) -> Block {
    Block::new(BlockKind::Paragraph, text)
}
fn code(text: &str) -> Block {
    Block::new(
        BlockKind::CodeBlock {
            language: "rust".into(),
        },
        text,
    )
}
fn grid() -> Block {
    Block::table(vec![vec!["ab", "cd"]])
}
fn initial(blocks: Vec<Block>) -> (RichDocument, RefTree, u64) {
    let mut high = 0;
    let tree = RefTree(blocks.iter().map(|b| Node::import(b, &mut high)).collect());
    let d = RichDocument::new(
        DocumentId(NonZeroU64::MIN),
        DocumentSchema::default(),
        blocks,
    )
    .unwrap();
    tree.check(d.state());
    (d, tree, high)
}
fn seed() -> Vec<Block> {
    let mut rich = paragraph("");
    let mut o = InlineObject::default();
    o.kind = "chip".into();
    o.payload = vec![42];
    rich.content = InlineContent::from_parts("🌱\u{fffc}", vec![(4, o)], vec![]).unwrap();
    rich.attrs.insert("lang".into(), "he".into());
    let mut a = quote("a", vec![paragraph("אב")]);
    a.attrs.insert("key".into(), "A".into());
    vec![
        code("abc"),
        rich,
        quote(
            "grid",
            vec![
                paragraph("abc"),
                grid(),
                paragraph("xyz"),
                paragraph("abc"),
                Block::new(BlockKind::Divider, ""),
            ],
        ),
        paragraph("bold"),
        quote("skip", vec![]),
        paragraph("\rX\n"),
        paragraph("e\u{301}"),
        quote("shared", vec![quote("", vec![paragraph("B")])]),
        a,
        quote("b", vec![Block::new(BlockKind::Divider, "")]),
        paragraph("hey"),
    ]
}
/// Effective counts in the same order as the public operation names.
pub const OPERATIONS: [&str; 17] = [
    "ReplaceText",
    "ReplaceCodeText",
    "AddMark",
    "RemoveMark",
    "InsertBlock",
    "DeleteBlock",
    "SplitBlock",
    "JoinBlock",
    "ConvertBlock",
    "MoveSubtree",
    "WrapInContainer",
    "UnwrapContainer",
    "TableStructurePatch",
    "replace_selection",
    "Undo",
    "Redo",
    "Skip",
];
/// Differential campaign counters. Inapplicable choices are excluded from coverage.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct Report {
    /// Operations that changed the reference tree.
    pub effective_ops: usize,
    /// Effective counts indexed by [`OPERATIONS`].
    pub counts: [usize; 17],
    /// Invalid edits rejected without publication.
    pub rejected: usize,
    /// Valid edits preserving the snapshot.
    pub no_ops: usize,
    /// Choices whose preconditions were absent.
    pub inapplicable: usize,
    /// Row insertion/deletion, column insertion/deletion and full replacement.
    pub table_mutations: [usize; 5],
    /// Whole-grid moves.
    pub table_moves: usize,
    /// Between cells, into/out of a grid, block selection and atomic gaps.
    pub selection_cases: [usize; 5],
    /// Code suffix, rich text, insertion, multi-step insertion, overlapping code.
    pub skip_cases: [usize; 5],
    /// Truncated history stacks.
    pub barriers: usize,
    /// Transactions combining a recorded insertion and text edit.
    pub mixed_records: usize,
    /// Skipped text edits followed by a shared-parent split.
    pub skipped_splits: usize,
    /// Truncations caused by lost neighbours at a split.
    pub split_barriers: usize,
    /// CRLF and combining-mark edits, respectively.
    pub composite_edits: [usize; 2],
    /// Reappearances of previously detached identities.
    pub restored_ids: usize,
    /// Undo restored a nonempty backward text selection.
    pub reversed_restores: usize,
    /// A skipped edit preserved or remapped a live selection.
    pub skip_selections: usize,
    /// Undo or redo restored a selection through a rebased frame.
    pub skip_restores: usize,
    /// Rebased restorations whose offsets changed across the skipped edit.
    pub shifted_restores: usize,
}
// Fixed roots isolate code, objects, grid operations, marks and skipped edits.
// All remaining roots participate in arbitrary structural edits.
const SHARED: usize = 7;
const FLOW: usize = SHARED + 1;
fn table_index(flow: &Node) -> usize {
    flow.children
        .iter()
        .position(|n| matches!(n.kind, BlockKind::Table { .. }))
        .unwrap()
}
fn check_stamps(
    old: &DocState,
    new: &DocState,
    nodes: &[Node],
    max_seen: &mut BTreeMap<Id, u64>,
) -> usize {
    let mut restored = 0;
    for n in nodes {
        let stamp = new.block_by_id(n.id).unwrap().content_stamp();
        if let Some(high) = max_seen.insert(n.id, stamp) {
            let previous = old.block_by_id(n.id);
            let changed = match previous {
                Ok(prev) => {
                    prev.kind() != &n.kind
                        || prev.attrs() != &n.attrs
                        || prev.text() != n.text
                        || prev.inline().is_some_and(|i| {
                            i.marks().spans() != n.marks || i.objects().entries() != n.objects
                        })
                }
                Err(DocError::MissingBlock) => {
                    restored += 1;
                    true
                }
                Err(e) => panic!("unexpected prior block error {e:?}"),
            };
            assert!(
                stamp >= high && (!changed || stamp > high),
                "{:?} {high} -> {stamp}, changed={changed}",
                n.id
            );
        }
        restored += check_stamps(old, new, &n.children, max_seen);
    }
    restored
}
fn check_caret(commit: &Commit) {
    if let Some(p) = commit.caret() {
        assert!(commit.state().native_text().offsets(p).is_ok(), "{p:?}");
    }
}
fn check_selection(doc: &RichDocument) {
    match doc.selection() {
        Some(DocSelection::Text(a, b)) => {
            for p in [a, b] {
                assert!(doc.state().native_text().offsets(*p).is_ok(), "{p:?}");
            }
        }
        Some(DocSelection::Blocks(ids)) => {
            assert!(!ids.is_empty());
            for &id in ids {
                assert!(doc.state().block_by_id(id).is_ok());
            }
        }
        None => {}
    }
}
// Generated selections live in the grid flow, composite text, or the header
// receiving skipped prefix edits. Other roots can change independently.
fn map_text(selection: &mut Option<DocSelection>, map: impl Fn(DocPoint) -> DocPoint) {
    if let Some(DocSelection::Text(a, b)) = selection {
        *a = map(*a);
        *b = map(*b);
    }
}
fn shift_prefix(selection: &mut Option<DocSelection>, id: Id) -> bool {
    let old = selection.clone();
    map_text(selection, |p| {
        if p.block() == id {
            DocPoint::new(id, p.offset() + 1)
        } else {
            p
        }
    });
    *selection != old
}
fn grid_gap(old: &Node, new: &Node, p: DocPoint) -> DocPoint {
    let start = |n: &Node| DocPoint::new(n.id, 0);
    let end = |n: &Node| DocPoint::new(n.id, n.text.len());
    for (i, row) in old.children.iter().enumerate() {
        let Some(col) = row.children.iter().position(|c| c.id == p.block()) else {
            continue;
        };
        if let Some(survivor) = new.children.iter().find(|r| r.id == row.id) {
            if survivor.children.iter().any(|c| c.id == p.block()) {
                return p;
            }
            return survivor
                .children
                .get(col)
                .map_or_else(|| end(survivor.children.last().unwrap()), start);
        }
        // A full grid replacement has no surviving row. Otherwise the next
        // row occupies the deleted slot, or we land at the previous row's end.
        if new.children.len() >= old.children.len()
            || !old.children.iter().any(|r| r.id == new.children[0].id)
        {
            return start(&new.children[0].children[0]);
        }
        return new.children.get(i).map_or_else(
            || end(new.children.last().unwrap().children.last().unwrap()),
            |r| start(&r.children[0]),
        );
    }
    p
}
fn reversed(tree: &RefTree, selection: &Option<DocSelection>) -> bool {
    let Some(DocSelection::Text(a, b)) = selection else {
        return false;
    };
    if a.block() == b.block() {
        return a.offset() > b.offset();
    }
    let mut pending: Vec<_> = tree.0.iter().rev().collect();
    while let Some(node) = pending.pop() {
        if node.id == a.block() || node.id == b.block() {
            return node.id == b.block();
        }
        pending.extend(node.children.iter().rev());
    }
    panic!("missing reference endpoints")
}
struct RefFrame {
    tree: RefTree,
    before_sel: Option<DocSelection>,
    after_sel: Option<DocSelection>,
    rebased: bool,
    shifted_before: bool,
    shifted_after: bool,
}
struct Machine {
    doc: RichDocument,
    tree: RefTree,
    high: u64,
    undo: Vec<RefFrame>,
    redo: Vec<RefFrame>,
    selection: Option<DocSelection>,
    versions: VecDeque<(RefTree, Arc<DocState>)>,
    max_seen: BTreeMap<Id, u64>,
}
impl Machine {
    fn new() -> Self {
        let (doc, tree, high) = initial(seed());
        let mut max_seen = BTreeMap::new();
        check_stamps(doc.state(), doc.state(), &tree.0, &mut max_seen);
        Self {
            max_seen,
            versions: VecDeque::from([(tree.clone(), doc.snapshot())]),
            doc,
            tree,
            high,
            undo: vec![],
            redo: vec![],
            selection: None,
        }
    }
    fn verify(&mut self) {
        if self.versions.len() == 3 {
            self.versions.pop_front();
        }
        self.versions
            .push_back((self.tree.clone(), self.doc.snapshot()));
        for (tree, state) in &self.versions {
            tree.check(state)
        }
        assert_eq!(self.doc.history().undo_len(), self.undo.len());
        assert_eq!(self.doc.history().redo_len(), self.redo.len());
    }
    fn skip_split(&mut self, report: &mut Report) {
        let parent = &self.tree.0[SHARED].children[0];
        let id = parent.id;
        // Each recorded child insertion prepends a sibling. A cut between
        // the first two children survives exactly while that pair is adjacent.
        let pair = [parent.children[0].id, parent.children[1].id];
        let cut = |t: &RefTree| {
            t.0[SHARED].children[0]
                .children
                .windows(2)
                .position(|w| [w[0].id, w[1].id] == pair)
                .map(|i| i + 1)
        };
        let mut barriers = self.doc.history().barriers();
        for stack in [&mut self.undo, &mut self.redo] {
            if let Some(i) = stack.iter().rposition(|f| cut(&f.tree).is_none()) {
                stack.drain(..=i);
                barriers += 1;
                report.barriers += 1;
                report.split_barriers += 1;
            }
        }
        let suffix = alloc(&mut self.high);
        let steps = [
            Step::text(self.tree.0[4].id, 0..0, "!"),
            Step::SplitBlock(id, 0, 1),
        ];
        for t in self
            .undo
            .iter_mut()
            .chain(&mut self.redo)
            .map(|f| &mut f.tree)
            .chain([&mut self.tree])
        {
            let at = cut(t).unwrap();
            t.0[4].text.insert(0, '!');
            let siblings = &mut t.0[SHARED].children;
            let mut right = siblings[0].clone();
            right.id = suffix;
            right.children = siblings[0].children.split_off(at);
            siblings.insert(1, right);
        }
        check_caret(&self.doc.transact(steps, HistoryPolicy::Skip).unwrap());
        assert_eq!(self.doc.history().barriers(), barriers);
        report.skipped_splits += 1;
    }
    fn skip(&mut self, key: usize, report: &mut Report) {
        if key.is_multiple_of(2) && self.tree.0[SHARED].children[0].children.len() > 1 {
            self.skip_split(report);
            return;
        }
        let case = key % 5;
        let mut steps = vec![];
        let mut barriers = self.doc.history().barriers();
        let code = &self.tree.0[0];
        let lane = &self.tree.0[4];
        let mut inserted = vec![];
        let replace = if code.text.starts_with('Q') { "R" } else { "Q" };
        match case {
            0 => {
                let end = code.text.len();
                steps.push(Step::ReplaceCodeText(
                    code.id,
                    edits(end, &[(end, end, "!")]),
                ));
            }
            1 => steps.push(Step::text(lane.id, 0..0, "!")),
            2 | 3 => {
                for i in 0..case - 1 {
                    let b = paragraph(if i == 0 { "C" } else { "D" });
                    inserted.push(Node::import(&b, &mut self.high));
                    steps.push(Step::insert(Owner(lane.id), i, b));
                }
            }
            _ => {
                // Every recorded source edit changes exactly the first character.
                // The closest snapshot with a different value bounds each stack.
                for stack in [&mut self.undo, &mut self.redo] {
                    if let Some(i) = stack.iter().rposition(|f| f.tree.0[0].text != code.text) {
                        stack.drain(..=i);
                        barriers += 1;
                        report.barriers += 1;
                    }
                }
                steps.push(Step::ReplaceCodeText(
                    code.id,
                    edits(code.text.len(), &[(0, 1, replace)]),
                ));
            }
        }
        for t in self
            .undo
            .iter_mut()
            .chain(&mut self.redo)
            .map(|f| &mut f.tree)
            .chain([&mut self.tree])
        {
            match case {
                0 => t.0[0].text.push('!'),
                1 => t.0[4].text.insert(0, '!'),
                2 | 3 => {
                    t.0[4].children.splice(0..0, inserted.clone());
                }
                _ => t.0[0].text.replace_range(0..1, replace),
            }
        }
        check_caret(&self.doc.transact(steps, HistoryPolicy::Skip).unwrap());
        assert_eq!(self.doc.history().barriers(), barriers);
        report.skip_cases[case] += 1;
    }
    fn travel(&mut self, undo: bool, report: &mut Report) -> bool {
        let (src, dst) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some(mut frame) = src.pop() else {
            return false;
        };
        assert!(
            if undo {
                self.doc.undo()
            } else {
                self.doc.redo()
            }
            .unwrap()
        );
        std::mem::swap(&mut self.tree, &mut frame.tree);
        let (selection, shifted) = if undo {
            (&frame.before_sel, frame.shifted_before)
        } else {
            (&frame.after_sel, frame.shifted_after)
        };
        self.selection = selection.clone();
        report.reversed_restores += usize::from(undo && reversed(&self.tree, selection));
        report.skip_restores += usize::from(frame.rebased && selection.is_some());
        report.shifted_restores += usize::from(shifted);
        dst.push(frame);
        true
    }
    fn action(
        &mut self,
        op: usize,
        key: usize,
        report: &mut Report,
        before_sel: &mut Option<DocSelection>,
    ) -> bool {
        let nodes = &mut self.tree.0;
        let len = nodes.len();
        let i = FLOW + key % (len - FLOW);
        let chosen = &nodes[i];
        let id = chosen.id;
        let step = match op {
            0 => {
                let n = &mut nodes[1];
                let s = if key.is_multiple_of(2) { "α" } else { "z" };
                n.text.insert_str(0, s);
                n.objects[0].0 += s.len();
                Step::text(n.id, 0..0, s)
            }
            1 => {
                let n = &mut nodes[0];
                let s = if n.text.starts_with('a') { "Z" } else { "a" };
                let c = edits(n.text.len(), &[(0, 1, s)]);
                n.text.replace_range(0..1, s);
                Step::ReplaceCodeText(n.id, c)
            }
            2 | 3 => {
                let n = &mut nodes[3];
                let span = MarkSpan::new(
                    0..4,
                    if key.is_multiple_of(2) {
                        MarkKind::Bold
                    } else {
                        MarkKind::Highlight(key as u32)
                    },
                );
                if op == 2 {
                    if !n.marks.is_empty() {
                        return false;
                    }
                    n.marks.push(span.clone());
                    Step::AddMark(n.id, span)
                } else {
                    let Some(span) = n.marks.pop() else {
                        return false;
                    };
                    Step::RemoveMark(n.id, span)
                }
            }
            4 if key.is_multiple_of(3) => {
                let outer = &mut nodes[SHARED];
                let parent = &mut outer.children[0];
                let child = paragraph("A");
                parent
                    .children
                    .insert(0, Node::import(&child, &mut self.high));
                outer.text.insert(0, '+');
                let steps = [
                    Step::insert(Owner(parent.id), 0, child),
                    Step::text(outer.id, 0..0, "+"),
                ];
                check_caret(&self.doc.transact(steps, HistoryPolicy::Record).unwrap());
                report.mixed_records += 1;
                return true;
            }
            4 => {
                let block = if key.is_multiple_of(2) {
                    quote("q", vec![paragraph("漢字")])
                } else {
                    paragraph("a")
                };
                nodes.insert(i, Node::import(&block, &mut self.high));
                Step::insert(Root, i, block)
            }
            5 if len > FLOW + 1 => {
                nodes.remove(i);
                Step::DeleteBlock(id)
            }
            6 => {
                let at = key % (chosen.text.len() + 1);
                let cut = (key / 3) % (chosen.children.len() + 1);
                let mut right = chosen.clone();
                right.id = alloc(&mut self.high);
                right.text = nodes[i].text.split_off(at);
                right.children = nodes[i].children.split_off(cut);
                nodes.insert(i + 1, right);
                Step::SplitBlock(id, at, cut)
            }
            7 if i + 1 < len
                && (chosen.kind != BlockKind::Paragraph || nodes[i + 1].children.is_empty()) =>
            {
                let mut other = nodes.remove(i + 1);
                nodes[i].text.push_str(&other.text);
                nodes[i].children.append(&mut other.children);
                Step::JoinBlock(id, other.id)
            }
            8 => {
                let k = match chosen.kind {
                    BlockKind::Toggle { collapsed: true } => BlockKind::Quote,
                    _ => BlockKind::Toggle { collapsed: true },
                };
                nodes[i].kind = k.clone();
                Step::ConvertBlock(id, k)
            }
            9 if key.is_multiple_of(3) => {
                let flow = &mut nodes[2];
                let from = table_index(flow);
                let to = 3 - from;
                let table = flow.children.remove(from);
                let id = table.id;
                flow.children.insert(to, table);
                report.table_moves += 1;
                Step::MoveSubtree(id, Owner(flow.id), to)
            }
            9 if len > FLOW + 1 => {
                let j = FLOW + (key / 7) % (len - FLOW);
                if j == i {
                    return false;
                }
                let n = nodes.remove(i);
                if key.is_multiple_of(2)
                    && nodes[j.min(nodes.len() - 1)].kind != BlockKind::Paragraph
                {
                    let dest = &mut nodes[j.min(len - 2)];
                    if n.height() >= 15 {
                        nodes.insert(i, n);
                        return false;
                    }
                    dest.children.insert(0, n);
                    Step::MoveSubtree(id, Owner(dest.id), 0)
                } else {
                    nodes.insert(j, n);
                    Step::MoveSubtree(id, Root, j)
                }
            }
            10 => {
                let end = i + 1 + key % (len - i);
                if nodes[i..end].iter().any(|n| n.height() >= 15) {
                    return false;
                }
                let mut wrap = Node::import(&quote("", vec![]), &mut self.high);
                wrap.children = nodes.drain(i..end).collect();
                nodes.insert(i, wrap);
                Step::WrapInContainer(Root, i..end, BlockKind::Quote)
            }
            11 if !chosen.children.is_empty()
                && chosen.children.iter().all(|n| {
                    matches!(
                        n.kind,
                        BlockKind::Quote | BlockKind::Toggle { .. } | BlockKind::Paragraph
                    ) && n.text.is_ascii()
                }) =>
            {
                let n = nodes.remove(i);
                nodes.splice(i..i, n.children);
                Step::UnwrapContainer(id)
            }
            12 => {
                let index = table_index(&nodes[2]);
                let table = &mut nodes[2].children[index];
                let old_table = table.clone();
                let Some(mutation) = table.mutate_grid(key, &mut self.high) else {
                    return false;
                };
                map_text(&mut self.selection, |p| grid_gap(&old_table, table, p));
                report.table_mutations[key % 5] += 1;
                Step::TableStructurePatch(table.id, mutation)
            }
            13 if key % 7 >= 5 => {
                let case = key % 7 - 5;
                let n = &mut nodes[5 + case];
                let (range, insert, floor) = match n.text.as_str() {
                    "\rX\n" => (1..2, "", 0),
                    "\r\n" => (0..2, "\rX\n", 3),
                    "e\u{301}" => (0..3, "e", 1),
                    "e" => (1..1, "\u{301}", 3),
                    _ => unreachable!(),
                };
                let a = DocPoint::new(n.id, range.start);
                let b = DocPoint::new(n.id, range.end);
                let sel = if key.is_multiple_of(2) {
                    DocSelection::Text(a, b)
                } else {
                    DocSelection::Text(b, a)
                };
                *before_sel = Some(sel.clone());
                let p = DocPoint::new(n.id, floor);
                self.selection = Some(DocSelection::Text(p, p));
                n.text.replace_range(range, insert);
                let commit = self
                    .doc
                    .replace_selection(sel, DocSlice::text(insert))
                    .unwrap();
                check_caret(&commit);
                assert_eq!(commit.caret(), Some(DocPoint::new(n.id, floor)));
                report.composite_edits[case] += 1;
                return true;
            }
            13 => {
                let Some((selection, slice, p)) = nodes[2].replace(key, &mut self.high) else {
                    return false;
                };
                *before_sel = Some(selection.clone());
                self.selection = Some(DocSelection::Text(p, p));
                let commit = self.doc.replace_selection(selection, slice).unwrap();
                assert_eq!(commit.caret(), Some(p));
                check_caret(&commit);
                report.selection_cases[key % 5] += 1;
                return true;
            }
            14 | 15 => return self.travel(op == 14, report),
            16 => {
                let prefix = nodes[4].id;
                let len = nodes[4].text.len();
                self.skip(key, report);
                let shifted = self.tree.0[4].text.len() != len;
                if shifted {
                    shift_prefix(&mut self.selection, prefix);
                }
                for frame in self.undo.iter_mut().chain(&mut self.redo) {
                    frame.rebased = true;
                    if shifted {
                        frame.shifted_before |= shift_prefix(&mut frame.before_sel, prefix);
                        frame.shifted_after |= shift_prefix(&mut frame.after_sel, prefix);
                    }
                }
                report.skip_selections += usize::from(self.selection.is_some());
                return true;
            }
            _ => return false,
        };
        check_caret(&self.doc.apply(step).unwrap());
        true
    }
    fn attempt(&mut self, byte: u8, report: &mut Report) {
        self.execute(byte, report);
        assert_eq!(
            self.doc.selection(),
            self.selection.as_ref(),
            "byte={byte}, counters={report:?}"
        );
        check_selection(&self.doc);
    }
    fn execute(&mut self, byte: u8, report: &mut Report) {
        let op = byte as usize % 19;
        let key = byte as usize / 19 + self.high as usize * 13;
        let before = self.tree.clone();
        let old = self.doc.snapshot();
        if op == 17 {
            assert!(
                self.doc
                    .apply(Step::DeleteBlock(
                        self.tree.0[2].children[table_index(&self.tree.0[2])].children[0].id
                    ))
                    .is_err()
            );
            assert!(Arc::ptr_eq(&old, &self.doc.snapshot()));
            report.rejected += 1;
            return;
        }
        if op == 18 {
            let p = DocPoint::new(self.tree.0[4].id, 0);
            if key % 3 == 2 {
                self.selection = Some(DocSelection::Text(p, p));
            }
            let commit = match key % 3 {
                0 => self
                    .doc
                    .apply(Step::MoveSubtree(self.tree.0[FLOW].id, Root, FLOW)),
                1 => self.doc.apply(Step::text(p.block(), 0..0, "")),
                _ => self
                    .doc
                    .replace_selection(DocSelection::Text(p, p), DocSlice::Blocks(vec![])),
            }
            .unwrap();
            check_caret(&commit);
            assert_eq!(self.doc.history().redo_len(), self.redo.len());
            assert_eq!(self.doc.history().undo_len(), self.undo.len());
            assert!(Arc::ptr_eq(&old, &self.doc.snapshot()));
            report.no_ops += 1;
            return;
        }
        let mut before_sel = self.selection.clone();
        if !self.action(op, key, report, &mut before_sel) {
            assert_eq!(before, self.tree);
            report.inapplicable += 1;
            return;
        }
        assert_ne!(self.tree, before);
        assert!(self.doc.state().revision() > old.revision());
        if op < 14 {
            self.undo.push(RefFrame {
                tree: before,
                before_sel,
                after_sel: self.selection.clone(),
                rebased: false,
                shifted_before: false,
                shifted_after: false,
            });
            self.redo.clear()
        }
        report.restored_ids +=
            check_stamps(&old, self.doc.state(), &self.tree.0, &mut self.max_seen);
        self.verify();
        report.effective_ops += 1;
        report.counts[op] += 1;
    }
}
fn edits(len: usize, items: &[(usize, usize, &str)]) -> ChangeSet {
    ChangeSet::from_edits(
        len,
        items.iter().map(|&(a, b, s)| TextEdit::replace(a, b, s)),
    )
    .unwrap()
}
/// Replay independent bounded sequences from a fuzzer input.
pub fn replay(bytes: &[u8]) -> Report {
    let mut report = Report::default();
    for chunk in bytes.chunks(64) {
        let mut m = Machine::new();
        for &b in chunk {
            m.attempt(b, &mut report);
        }
    }
    report
}
/// Deterministic operation budget, counting only observable tree changes.
pub fn campaign(target: usize) -> Report {
    let mut rng = 0x5ae9_4bbd_6903_61c7u64;
    let mut report = Report::default();
    while report.effective_ops < target {
        let mut m = Machine::new();
        for _ in 0..64 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let byte = if !m.redo.is_empty() && rng & 3 == 0 {
                15
            } else {
                rng as u8
            };
            m.attempt(byte, &mut report);
            if report.effective_ops == target {
                break;
            }
        }
    }
    if target >= 100_000 {
        assert!(
            report.mixed_records >= 500
                && report.skipped_splits >= 100
                && report.split_barriers >= 100,
            "{report:?}"
        );
        assert!(
            report.restored_ids >= 500 && report.composite_edits.iter().all(|&n| n >= 100),
            "{report:?}"
        );
        assert!(report.table_moves > 500 && report.barriers > 100);
        for counts in [
            report.table_mutations,
            report.selection_cases,
            report.skip_cases,
        ] {
            assert!(counts.into_iter().all(|n| n >= 100), "{report:?}");
        }
    }
    report
}
/// Exercise asymmetric child cuts and two full boundary leaves while retaining
/// all three independently materialized reference snapshots.
pub fn join_seeds() {
    for (left, right) in [(0, 0), (0, 3), (2, 0), (2, 3), (32, 32)] {
        let mut a = quote("l", vec![paragraph("a"); left]);
        a.attrs.insert("side".into(), "left".into());
        let mut b = Block::new(BlockKind::Toggle { collapsed: true }, "r")
            .with_children(vec![paragraph("b"); right]);
        b.attrs.insert("side".into(), "right".into());
        let (mut doc, original, mut high) = initial(vec![a, b]);
        let first = doc.snapshot();
        let mut joined = original.clone();
        let mut second = joined.0.pop().unwrap();
        let id = joined.0[0].id;
        let join = doc.apply(Step::JoinBlock(id, second.id)).unwrap();
        joined.0[0].text.push_str(&second.text);
        joined.0[0].children.append(&mut second.children);
        let mut split = joined.clone();
        let mut new_node = split.0[0].clone();
        new_node.id = alloc(&mut high);
        new_node.text = split.0[0].text.split_off(1);
        new_node.children = split.0[0].children.split_off(left);
        split.0.push(new_node);
        let cut = doc.apply(Step::SplitBlock(id, 1, left)).unwrap();
        for state in [join.state(), cut.state()] {
            assert!(state.stats().block_loc_writes <= 32)
        }
        original.check(&first);
        joined.check(join.state());
        split.check(cut.state());
        doc.undo().unwrap();
        joined.check(doc.state());
        doc.undo().unwrap();
        original.check(doc.state());
        doc.redo().unwrap();
        doc.redo().unwrap();
        split.check(doc.state());
    }
}
/// Exercise depth rejection, partial grids, canonical clipboard and coalesced
/// mirror recovery through a skipped edit.
pub fn regression_seeds() {
    let mut deep = quote("leaf", vec![]);
    for _ in 1..16 {
        deep = quote("", vec![deep])
    }
    let (mut d, t, _) = initial(vec![deep, paragraph("x")]);
    let mut p = &t.0[0];
    while !p.children.is_empty() {
        p = &p.children[0]
    }
    for step in [
        Step::MoveSubtree(t.0[1].id, Owner(p.id), 0),
        Step::WrapInContainer(Root, 0..1, BlockKind::Quote),
    ] {
        assert_eq!(d.apply(step).unwrap_err(), DocError::Depth);
        t.check(d.state())
    }
    for back in [true, false] {
        let bytes = DocSlice::Blocks(vec![grid()]).encode().unwrap();
        let slice = DocSlice::decode(&bytes, DecodeLimits::default()).unwrap();
        assert_eq!(slice.encode().unwrap(), bytes);
        let DocSlice::Blocks(blocks) = slice else {
            panic!()
        };
        let (mut d, tree, _) = initial(blocks);
        let mut changed = tree.clone();
        let cells = &mut changed.0[0].children[0].children;
        let a = DocPoint::new(cells[0].id, 1);
        let b = DocPoint::new(cells[1].id, 1);
        cells[0].text = "aX".into();
        cells[1].text = "d".into();
        d.replace_selection(
            if back {
                DocSelection::Text(b, a)
            } else {
                DocSelection::Text(a, b)
            },
            DocSlice::text("X"),
        )
        .unwrap();
        changed.check(d.state());
        d.undo().unwrap();
        tree.check(d.state());
    }
    let (mut d, mut tree, _) = initial(vec![code("abcXfgz")]);
    let id = tree.0[0].id;
    let mut m = Mapping::default();
    let del = edits(7, &[(1, 3, ""), (4, 6, "")]);
    let skip = edits(3, &[(1, 2, "")]);
    for c in [&del, &skip, &edits(2, &[(1, 1, "bcfg")])] {
        m.push(StepMap::Text(id, c.desc().clone()));
    }
    assert!(m.link_mirror(0, 2));
    assert_eq!(
        m.map(DocPoint::new(id, 5), MapAssoc::After)
            .point()
            .offset(),
        4
    );
    d.apply(Step::ReplaceCodeText(id, del)).unwrap();
    d.transact([Step::ReplaceCodeText(id, skip)], HistoryPolicy::Skip)
        .unwrap();
    tree.0[0].text = "az".into();
    tree.check(d.state());
    d.undo().unwrap();
    tree.0[0].text = "abcfgz".into();
    tree.check(d.state());
}

fn validated(blocks: Vec<Block>) -> Arc<DocState> {
    DocState::new(
        DocumentId(NonZeroU64::MIN),
        DocumentSchema::default(),
        blocks,
    )
    .unwrap()
}
fn chunks(input: &str, width: usize, mut seed: u64) -> StreamStats {
    let limits = DecodeLimits::default();
    let expected = import_markdown(input, limits).unwrap();
    let mut stream = StreamRegion::new(limits);
    let mut rest = input.as_bytes();
    let mut stable = vec![];
    while !rest.is_empty() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let n = if width == 0 {
            1 + seed as usize % 17
        } else {
            width
        };
        let (chunk, next) = rest.split_at(rest.len().min(n));
        rest = next;
        let preview = stream.push_bytes(chunk).unwrap();
        assert!(preview.blocks().starts_with(&stable));
        stable.extend_from_slice(&preview.blocks()[stable.len()..preview.stable_len()]);
        validated(preview.blocks().to_vec());
    }
    let stats = stream.stats();
    assert_eq!(stats.total_bytes, input.len());
    assert!(
        stats.preview_bytes_parsed <= 8 * stats.total_bytes + 4096,
        "{stats:?}"
    );
    let actual = stream.finish().unwrap();
    assert_eq!(actual, expected);
    validated(actual);
    stats
}
/// Reparse the same UTF-8 input across byte, delimiter and random boundaries.
pub fn stream_chunk_invariance() {
    let fence = format!("```rust\n{}", "let a = \"🌍\";\n".repeat(2400));
    for input in [
        "[foo] and [alias][foo]\n\n[foo]: https://example.com\n",
        "- first\nlazy continuation\n\n  next\n  - [x] nested\n  - [ ] task\n\n> quote\n> > - nested\n> >   - ~~strike~~ and `code`",
        "中文 👨‍👩‍👧‍👦 🦀🌍\n===\n\n|一|two|\n|---|---|\n|崩|**bold**|\n",
        "a\r\n\r\n  ~~~~js\r\n  ```\r\n  ~~~\r\n  ~~~~  \r\n\r\n```\nx\n```\nnext",
        &fence,
    ] {
        chunks(input, 1, 1);
        for seed in [13, 799, 0x4b68_b927] {
            chunks(input, 0, seed);
        }
    }
    let stats = chunks(&format!("```rs\n{}", "x".repeat(65536)), 64, 1);
    assert_eq!(stats.fence_fast_bytes, 65536);
    assert_eq!(stats.preview_reparses, 0);
    chunks(&"p".repeat(32768), 64, 1);
    chunks(&"- more\n".repeat(512), 64, 1);
    chunks(&format!("a|b\n---|---\n{}", "c|d\n".repeat(256)), 64, 1);
}
/// Validate adapters and lossless paste through a fresh document, independent
/// of source identities and of the direction of the copied range.
pub fn formats_and_extraction() {
    let limits = DecodeLimits::default();
    let html = "<h2>Hi</h2><p><b>x</b><a href='javas&#99;ript:x'>y</a></p><pre><code class='language-rust'>x &lt; y</code></pre><table><tr><th>a</th><th>b</th></tr><tr><td>c</td></tr></table>";
    let blocks = import_html(html, limits).unwrap();
    assert_eq!(
        blocks[1].content.marks().spans(),
        [MarkSpan::new(0..1, MarkKind::Bold)]
    );
    assert_eq!(
        import_html(&export_html(&validated(blocks.clone())), limits).unwrap(),
        blocks
    );
    let md = "# Hi\n\n[no](data:text) **ok**\n\n- [x] task\n\n```rust\n```body\n```";
    let blocks = import_markdown(md, limits).unwrap();
    assert_eq!(
        blocks[1].content.marks().spans(),
        [MarkSpan::new(3..5, MarkKind::Bold)]
    );
    assert_eq!(
        import_markdown(&export_markdown(&validated(blocks.clone())), limits).unwrap(),
        blocks
    );
    for input in [
        &format!("{}text{}", "<div>".repeat(500), "</div>".repeat(500)),
        "<table><tr><td><b>a<td>b<tr><td>c",
        "<ul><li>x<h2>header</h2><hr></ul>",
        "<a href='broken",
        "<table><tr></table><!--unclosed",
    ] {
        validated(import_html(input, limits).unwrap());
    }
    for input in [
        &format!("{} word", ">".repeat(200)),
        "**[a](broken",
        "- > > ```\n\n",
        "- # heading\n\n  ---\n",
    ] {
        validated(import_markdown(input, limits).unwrap());
    }
    let doc = validated(vec![
        paragraph("abc"),
        quote("ef", vec![paragraph("gh")]),
        grid(),
        code("xyz"),
    ]);
    let id = |i| doc.editable_at(i).unwrap().id();
    let range = |a, b| DocSelection::Text(DocPoint::new(id(a), 1), DocPoint::new(id(b), 2));
    for (selection, expected) in [
        (range(0, 0), "b"),
        (range(0, 2), "bc\nef\ngh"),
        (range(3, 4), "b\ncd"),
        (range(4, 5), "d\nxy"),
        (range(0, 3), "bc\nef\ngh\nab"),
        (
            DocSelection::Blocks(vec![id(2), id(1), id(0), id(0)]),
            "abc\nef\ngh",
        ),
    ] {
        let slice = doc.extract_selection(&selection).unwrap();
        if let DocSelection::Text(a, b) = selection {
            assert_eq!(
                doc.extract_selection(&DocSelection::Text(b, a)).unwrap(),
                slice
            )
        }
        assert_eq!(slice.plain_text(), expected);
        let decoded = DocSlice::decode(&slice.encode().unwrap(), limits).unwrap();
        assert_eq!(slice, decoded);
        let target = validated(vec![paragraph("")]);
        let paste = DocSelection::Blocks(vec![target.child(Root, 0).unwrap()]);
        let result = replace_selection(&target, &paste, decoded).unwrap();
        assert_eq!(result.state().native_text().to_string(), expected);
        if let DocSlice::Blocks(flow) = slice {
            assert_eq!(result.state().export_blocks(), flow)
        }
    }
}

/// Bound both parser input and structural expansion independently of the fuzzer.
/// Compare byte-fragment decoding with one lossy conversion and a single parse.
pub fn format_differential(input: &[u8]) {
    let input = &input[..input.len().min(4096)];
    let text = String::from_utf8_lossy(input);
    let mut limits = DecodeLimits::default();
    limits.max_bytes = text.len();
    limits.max_depth = 1 + u16::from(input.first().copied().unwrap_or_default() % 16);
    limits.max_blocks = 1 + usize::from(input.last().copied().unwrap_or_default());
    let expected = import_markdown(&text, limits);
    let mut stream = StreamRegion::new(limits);
    let mut rest = input;
    while let Some(&first) = rest.first() {
        let (chunk, tail) = rest.split_at((1 + usize::from(first % 31)).min(rest.len()));
        stream.push_bytes(chunk).unwrap();
        rest = tail;
    }
    assert_eq!(stream.finish(), expected);
    for blocks in [expected, import_html(&text, limits)].into_iter().flatten() {
        let slice = DocSlice::Blocks(blocks);
        let bytes = slice.encode().unwrap();
        let mut wire = limits;
        wire.max_bytes = bytes.len();
        assert_eq!(DocSlice::decode(&bytes, wire).unwrap(), slice);
    }
}
