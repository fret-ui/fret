//! Overlap-aware ordering of primitives using a capacity-retaining bounds tree.

use fret_render::{BatchBreakCounts, BatchBreakReason, Rect};
use rustc_hash::FxHashMap;

const MAX_CHILDREN: usize = 12;
const MIN_CHILDREN: usize = MAX_CHILDREN.div_ceil(2);

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Bounds {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Bounds {
    const EMPTY: Self = Self {
        min: [0.0; 2],
        max: [0.0; 2],
    };
    pub(crate) const UNBOUNDED: Self = Self {
        min: [f32::NEG_INFINITY; 2],
        max: [f32::INFINITY; 2],
    };

    pub fn from_rect(r: Rect) -> Self {
        Self {
            min: [r.x, r.y],
            max: [r.x + r.width, r.y + r.height],
        }
    }

    #[inline]
    pub fn intersection(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        Self {
            min: [self.min[0].max(other.min[0]), self.min[1].max(other.min[1])],
            max: [self.max[0].min(other.max[0]), self.max[1].min(other.max[1])],
        }
    }

    pub fn is_empty(self) -> bool {
        !(self.min[0] < self.max[0] && self.min[1] < self.max[1])
    }

    pub fn as_array(self) -> [f32; 4] {
        [self.min[0], self.min[1], self.max[0], self.max[1]]
    }

    pub fn as_rect(self) -> Rect {
        let [x, y, right, bottom] = self.as_array();
        Rect::new(x, y, right - x, bottom - y)
    }

    fn overlaps(self, other: Self) -> bool {
        // The tree only indexes and queries nonempty bounds.
        self.min[0] < other.max[0]
            && other.min[0] < self.max[0]
            && self.min[1] < other.max[1]
            && other.min[1] < self.max[1]
    }

    pub(crate) fn contains(self, other: Self) -> bool {
        self.min[0] <= other.min[0]
            && self.min[1] <= other.min[1]
            && self.max[0] >= other.max[0]
            && self.max[1] >= other.max[1]
    }

    pub(crate) fn union(self, other: Self) -> Self {
        match (self.is_empty(), other.is_empty()) {
            (true, true) => Self::EMPTY,
            (true, false) => other,
            (false, true) => self,
            (false, false) => Self {
                min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
                max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
            },
        }
    }

    fn metric_edges(self, axis: usize) -> [f64; 2] {
        // Saturate infinite edges for scoring while retaining them for coverage.
        [
            f64::from(self.min[axis].max(f32::MIN)),
            f64::from(self.max[axis].min(f32::MAX)),
        ]
    }

    fn span(self, axis: usize) -> f64 {
        let [min, max] = self.metric_edges(axis);
        max - min
    }

    fn half_perimeter(self) -> f64 {
        self.span(0) + self.span(1)
    }

    fn enlargement(self, other: Self) -> f64 {
        // Measuring each edge separately preserves growth along a short axis.
        let growth = |axis| {
            let [min, max] = self.metric_edges(axis);
            let [other_min, other_max] = other.metric_edges(axis);
            (min - other_min).max(0.0) + (other_max - max).max(0.0)
        };
        growth(0) + growth(1)
    }

    fn center(self, axis: usize) -> f64 {
        let [min, max] = self.metric_edges(axis);
        min.midpoint(max)
    }

    fn area(self) -> f64 {
        if self.is_empty() {
            0.0
        } else {
            self.span(0) * self.span(1)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DrawPipeline {
    SimpleQuad,
    Quad,
    GradientQuad,
    Sprite(u32),
    BgImage(u32),
    Glyph(u32),
    PrivateGlyph(u32),
    MaterialGlyph(u32, u32),
    External(u32),
    Custom(u32),
    BackdropCustom(u32, u32),
}

use PreparedOp::Draw;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PreparedOp {
    Draw(DrawPipeline),
    Backdrop(u32),
    Layer(u32),
    RenderSlot(u32),
}

impl PreparedOp {
    fn binding_change(self, next: Self) -> BatchBreakReason {
        match (self, next) {
            (Draw(a), Draw(b)) => a.binding_change(b),
            _ => BatchBreakReason::PipelineKind,
        }
    }
}

impl DrawPipeline {
    fn binding_change(self, next: Self) -> BatchBreakReason {
        match (self, next) {
            (Self::MaterialGlyph(_, a), Self::MaterialGlyph(_, b)) if a == b => {
                BatchBreakReason::TextureOrAtlasPage
            }
            (Self::Sprite(_), Self::Sprite(_))
            | (Self::BgImage(_), Self::BgImage(_))
            | (Self::Glyph(_) | Self::PrivateGlyph(_), Self::Glyph(_) | Self::PrivateGlyph(_))
            | (Self::External(_), Self::External(_)) => BatchBreakReason::TextureOrAtlasPage,
            _ => BatchBreakReason::PipelineKind,
        }
    }
}

/// A draw boundary and its clipped logical bounds, in GPU upload order.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct BatchBreak {
    /// Index of the first instance in the batch.
    pub instance_start: u32,
    /// Why this batch starts a new draw.
    pub reason: BatchBreakReason,
    /// Surface-local logical bounds covered by the batch after clipping.
    pub bounds: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    order: u32,
    transform: usize,
    scissor: u32,
    op: PreparedOp,
}

impl Key {
    fn after(mut self, prior: Option<Self>) -> Self {
        if let Some(prior) = prior {
            self.order = prior.order;
            self.order += u32::from(self < prior);
        }
        self
    }

    fn boundary_reason(self, next: Self) -> BatchBreakReason {
        if self.transform == next.transform && self.scissor != next.scissor {
            BatchBreakReason::HardwareScissor
        } else if self.order != next.order {
            BatchBreakReason::OverlapOrder
        } else if self.transform != next.transform {
            BatchBreakReason::TransformChange
        } else {
            self.op.binding_change(next.op)
        }
    }
}

#[derive(Debug)]
struct Node {
    bounds: Bounds,
    max_key: Key,
    child_count: u8,
    children: [u32; MAX_CHILDREN],
}

impl Node {
    fn branch(nodes: &[Self], children: &[u32]) -> Self {
        let first = &nodes[children[0] as usize];
        let mut bounds = first.bounds;
        let mut max_key = first.max_key;
        let mut max_position = 0;
        for (position, &child) in children.iter().enumerate().skip(1) {
            let child = &nodes[child as usize];
            bounds = bounds.union(child.bounds);
            if child.max_key > max_key {
                max_key = child.max_key;
                max_position = position;
            }
        }
        let mut ordered = [0; MAX_CHILDREN];
        ordered[..children.len()].copy_from_slice(children);
        ordered.swap(max_position, children.len() - 1);
        Self {
            bounds,
            max_key,
            child_count: children.len() as u8,
            children: ordered,
        }
    }

    fn children(&self) -> &[u32] {
        &self.children[..usize::from(self.child_count)]
    }

    fn is_leaf(&self) -> bool {
        self.child_count == 0
    }
}

/// Balanced R-tree over paint bounds. Branches put their greatest-key child last
/// so the LIFO search can find a pruning key early.
///
/// Coalesced homogeneous run leaves reuse `children[0..2]` as `(member_start, member_count)` into
/// `leaf_members` so overlap queries remain exact for non-rectangular unions (e.g. L-shapes and
/// diagonal wire polylines) while keeping the tree compact.
#[derive(Debug, Default)]
struct BoundsTree {
    nodes: Vec<Node>,
    leaf_members: Vec<Bounds>,
    root: Option<u32>,
    max_leaf: u32,
    search: Vec<u32>,
    baseline: Option<Key>,
    baseline_bounds: Bounds,
}

impl BoundsTree {
    fn clear(&mut self) {
        self.nodes.clear();
        self.leaf_members.clear();
        self.root = None;
        self.search.clear();
        self.baseline = None;
    }

    fn leaf_overlaps_bounds(&self, node: &Node, query: Bounds) -> bool {
        if !node.bounds.overlaps(query) {
            return false;
        }
        let count = node.children[1] as usize;
        if count == 0 {
            return true;
        }
        let start = node.children[0] as usize;
        self.leaf_members[start..start + count]
            .iter()
            .any(|member| member.overlaps(query))
    }

    fn leaf_overlaps_slice(&self, node: &Node, union_bounds: Bounds, items: &[Item]) -> bool {
        if !node.bounds.overlaps(union_bounds) {
            return false;
        }
        if items.len() <= 1 {
            return self.leaf_overlaps_bounds(node, union_bounds);
        }
        let count = node.children[1] as usize;
        if count == 0 {
            return items.iter().any(|item| node.bounds.overlaps(item.bounds));
        }
        let start = node.children[0] as usize;
        let members = &self.leaf_members[start..start + count];
        items.iter().any(|item| {
            node.bounds.overlaps(item.bounds)
                && members.iter().any(|member| member.overlaps(item.bounds))
        })
    }

    fn max_overlap(&mut self, bounds: Bounds) -> Option<Key> {
        self.max_overlap_slice(bounds, &[])
    }

    fn max_overlap_slice(&mut self, bounds: Bounds, items: &[Item]) -> Option<Key> {
        let mut best = self.baseline.filter(|_| {
            if items.len() <= 1 {
                bounds.overlaps(self.baseline_bounds)
            } else {
                bounds.overlaps(self.baseline_bounds)
                    && items
                        .iter()
                        .any(|item| item.bounds.overlaps(self.baseline_bounds))
            }
        });
        let Some(root) = self.root else {
            return best;
        };
        let max = &self.nodes[self.max_leaf as usize];
        if self.leaf_overlaps_slice(max, bounds, items) {
            return best.max(Some(max.max_key));
        }
        if !bounds.overlaps(self.nodes[root as usize].bounds) {
            return best;
        }
        self.search.clear();
        self.search.push(root);
        while let Some(index) = self.search.pop() {
            let node = &self.nodes[index as usize];
            if best.is_some_and(|best| node.max_key <= best) {
                continue;
            }
            if node.is_leaf() {
                if self.leaf_overlaps_slice(node, bounds, items) {
                    best = Some(node.max_key);
                }
            } else {
                self.search
                    .extend(node.children().iter().copied().filter(|&index| {
                        let child = &self.nodes[index as usize];
                        best.is_none_or(|best| child.max_key > best)
                            && bounds.overlaps(child.bounds)
                    }));
            }
        }
        best
    }

    fn push_node(&mut self, node: Node) -> u32 {
        let index = self.nodes.len() as u32;
        self.nodes.push(node);
        index
    }

    fn insert(&mut self, bounds: Bounds, key: Key, opaque_cover: bool) -> Key {
        if bounds.is_empty() {
            return key;
        }
        if opaque_cover {
            let root = self.root.map(|index| &self.nodes[index as usize]);
            if root.is_none_or(|root| bounds.contains(root.bounds))
                && (self.baseline.is_none() || bounds.contains(self.baseline_bounds))
            {
                let key = key.after(self.baseline.max(root.map(|root| root.max_key)));
                // Every buried leaf overlaps the cover and has a key at most the cover's.
                // The spatial bound and key replace all leaves for future queries.
                self.clear();
                self.baseline = Some(key);
                self.baseline_bounds = bounds;
                return key;
            }
        }
        let key = key.after(self.max_overlap(bounds));
        self.insert_leaf_node(bounds, key, [0; MAX_CHILDREN])
    }

    fn insert_run(&mut self, bounds: Bounds, items: &[Item], key: Key) -> Key {
        if bounds.is_empty() {
            return key;
        }
        if items.len() <= 1 {
            return self.insert(bounds, key, false);
        }
        let key = key.after(self.max_overlap_slice(bounds, items));
        let member_start = self.leaf_members.len() as u32;
        self.leaf_members
            .extend(items.iter().map(|item| item.bounds));
        let member_count = items.len() as u32;
        let mut children = [0; MAX_CHILDREN];
        children[0] = member_start;
        children[1] = member_count;
        self.insert_leaf_node(bounds, key, children)
    }

    fn insert_leaf_node(&mut self, bounds: Bounds, key: Key, children: [u32; MAX_CHILDREN]) -> Key {
        let leaf = self.push_node(Node {
            bounds,
            max_key: key,
            child_count: 0,
            children,
        });
        let Some(root) = self.root else {
            self.root = Some(leaf);
            self.max_leaf = leaf;
            return key;
        };
        if key >= self.nodes[self.max_leaf as usize].max_key {
            self.max_leaf = leaf;
        }
        let sibling = if self.nodes[root as usize].is_leaf() {
            Some(leaf)
        } else {
            self.insert_into(root, leaf, bounds, key)
        };
        if let Some(sibling) = sibling {
            let branch = Node::branch(&self.nodes, &[root, sibling]);
            self.root = Some(self.push_node(branch));
        }
        key
    }

    fn insert_into(&mut self, branch: u32, leaf: u32, bounds: Bounds, key: Key) -> Option<u32> {
        let children = self.nodes[branch as usize].children();
        let count = children.len();
        let (added, position) = if self.nodes[children[0] as usize].is_leaf() {
            (Some(leaf), count)
        } else {
            let position = self.choose_subtree(children, bounds);
            let sibling = self.insert_into(children[position], leaf, bounds, key);
            (sibling, position)
        };
        if let Some(child) = added
            && count == MAX_CHILDREN
        {
            return Some(self.split_retaining_max_key(branch, child));
        }

        let node = &mut self.nodes[branch as usize];
        if let Some(child) = added {
            node.children[count] = child;
            node.child_count += 1;
        }
        node.bounds = node.bounds.union(bounds);
        let max_key_position = if key > node.max_key {
            node.max_key = key;
            position
        } else {
            count - 1
        };
        node.children
            .swap(max_key_position, usize::from(node.child_count) - 1);
        None
    }

    fn choose_subtree(&self, children: &[u32], bounds: Bounds) -> usize {
        let (position, _, _) = children
            .iter()
            .enumerate()
            .map(|(position, &index)| {
                let child = self.nodes[index as usize].bounds;
                (position, child.enlargement(bounds), child.half_perimeter())
            })
            .min_by(|&(_, a_growth, a_size), &(_, b_growth, b_size)| {
                a_growth
                    .total_cmp(&b_growth)
                    .then_with(|| a_size.total_cmp(&b_size))
            })
            .expect("branch has children");
        position
    }

    fn split_retaining_max_key(&mut self, branch: u32, added: u32) -> u32 {
        let mut children = [added; MAX_CHILDREN + 1];
        children[..MAX_CHILDREN].copy_from_slice(self.nodes[branch as usize].children());
        let mut centers = children.map(|index| {
            let bounds = self.nodes[index as usize].bounds;
            (index, [bounds.center(0), bounds.center(1)])
        });
        let mut best_children = children;
        let mut best_cut = MIN_CHILDREN;
        let mut best_score = None;
        let mut consider = |sorted: [u32; MAX_CHILDREN + 1]| {
            for cut in MIN_CHILDREN..=sorted.len() - MIN_CHILDREN {
                let (left, right) = sorted.split_at(cut);
                let left = self.enclose(left);
                let right = self.enclose(right);
                let perimeter = left.half_perimeter() + right.half_perimeter();
                let overlap = left.intersection(right).area();
                if best_score.is_none_or(|(best_perimeter, best_overlap)| {
                    perimeter
                        .total_cmp(&best_perimeter)
                        .then_with(|| overlap.total_cmp(&best_overlap))
                        .is_lt()
                }) {
                    best_score = Some((perimeter, overlap));
                    best_children = sorted;
                    best_cut = cut;
                }
            }
        };
        for axis in 0..2 {
            centers.sort_unstable_by(|&(a_index, a), &(b_index, b)| {
                a[axis]
                    .total_cmp(&b[axis])
                    .then_with(|| a[1 - axis].total_cmp(&b[1 - axis]))
                    .then_with(|| a_index.cmp(&b_index))
            });
            consider(centers.map(|(index, _)| index));

            // Edge order can separate different extents around a shared center.
            if centers.windows(2).any(|pair| pair[0].1 == pair[1].1) {
                for upper in [false, true] {
                    let mut edges = children.map(|index| {
                        let bounds = self.nodes[index as usize].bounds;
                        let edge = if upper { bounds.max } else { bounds.min };
                        (index, edge[axis])
                    });
                    edges.sort_unstable_by(|&(a_index, a), &(b_index, b)| {
                        a.total_cmp(&b).then_with(|| a_index.cmp(&b_index))
                    });
                    consider(edges.map(|(index, _)| index));
                }
            }
        }
        let (left, right) = best_children.split_at(best_cut);
        let left = Node::branch(&self.nodes, left);
        let right = Node::branch(&self.nodes, right);
        let (max_key_half, sibling) = if left.max_key >= right.max_key {
            (left, right)
        } else {
            (right, left)
        };
        self.nodes[branch as usize] = max_key_half;
        self.push_node(sibling)
    }

    fn enclose(&self, children: &[u32]) -> Bounds {
        children
            .iter()
            .map(|&index| self.nodes[index as usize].bounds)
            .reduce(Bounds::union)
            .expect("split group has children")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Item {
    key: BatchKey,
    bounds: Bounds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HardwareScissor {
    /// Surface-space physical pixels (used by isolated layers and sandbox flux bounds).
    Pixels([i32; 4]),
    /// Unquantized surface-local logical clip bounds `[left, top, right, bottom]` stored as
    /// canonical `f32` bits and mapped at record time through `view_proj` and `viewport`.
    Logical([u32; 4]),
}

impl HardwareScissor {
    pub(crate) fn logical(bounds: Bounds) -> Option<Self> {
        let edges = bounds.as_array();
        if bounds.is_empty() || !edges.into_iter().all(f32::is_finite) {
            return None;
        }
        Some(Self::Logical(
            edges.map(|edge| if edge == 0.0 { 0 } else { edge.to_bits() }),
        ))
    }

    pub(crate) fn to_bounds(bits: [u32; 4]) -> Bounds {
        Bounds {
            min: [f32::from_bits(bits[0]), f32::from_bits(bits[1])],
            max: [f32::from_bits(bits[2]), f32::from_bits(bits[3])],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BatchKey {
    pub op: PreparedOp,
    /// Render target scope. Changes preserve paint order at the boundary.
    pub scope: u32,
    pub transform: usize,
    pub scissor: Option<HardwareScissor>,
    pub vertex_count: u32,
    pub barrier: bool,
    pub non_planar_transform: bool,
    pub opaque_cover: bool,
}

impl BatchKey {
    pub fn new(op: PreparedOp, transform: usize) -> Self {
        Self {
            op,
            scope: 0,
            transform,
            scissor: None,
            vertex_count: 4,
            barrier: !matches!(op, Draw(_)),
            non_planar_transform: false,
            opaque_cover: false,
        }
    }

    fn segment_break(self, next: Self) -> Option<BatchBreakReason> {
        if self.barrier || next.barrier || self.scope != next.scope {
            Some(BatchBreakReason::Barrier)
        } else if self.transform != next.transform
            && (self.non_planar_transform || next.non_planar_transform)
        {
            Some(BatchBreakReason::TransformChange)
        } else {
            None
        }
    }

    fn same_draw_state(self, next: Self) -> bool {
        self.transform == next.transform
            && self.scissor == next.scissor
            && self.op == next.op
            && self.vertex_count == next.vertex_count
    }

    fn ordering_key(self, scissor: u32) -> Key {
        Key {
            order: 0,
            transform: self.transform,
            scissor,
            op: self.op,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Batch {
    pub key: BatchKey,
    pub start: u32,
    pub end: u32,
    reason: Option<BatchBreakReason>,
}

/// Reuses CPU ordering metadata when only paint parameters changed.
#[derive(Debug, Default)]
pub(crate) struct Batcher {
    items: Vec<Item>,
    trace_bounds: Vec<(u32, Bounds)>,
    len: usize,
    changed: bool,
    tree: BoundsTree,
    scissors: FxHashMap<HardwareScissor, u32>,
    keys: Vec<(Key, u32, u32)>,
    pub permutation: Vec<u32>,
    pub batches: Vec<Batch>,
    pub breaks: BatchBreakCounts,
}

impl Batcher {
    pub fn invalidate(&mut self) {
        self.items.clear();
        self.trace_bounds.clear();
        self.permutation.clear();
        self.batches.clear();
        self.breaks = BatchBreakCounts::default();
    }

    pub(crate) fn item_count(&self) -> usize {
        self.len
    }

    pub fn begin(&mut self) {
        self.len = 0;
        self.changed = false;
        self.trace_bounds.clear();
    }

    #[inline]
    pub fn push(&mut self, mut key: BatchKey, bounds: Bounds) {
        key.barrier |= !matches!(key.op, Draw(_));
        let bounds = if bounds.is_empty() {
            Bounds::EMPTY
        } else {
            bounds
        };
        let item = Item { key, bounds };
        if let Some(prior) = self.items.get_mut(self.len) {
            if *prior != item {
                self.changed = true;
                *prior = item;
            }
        } else {
            self.items.push(item);
            self.changed = true;
        }
        self.len += 1;
    }

    pub fn push_with_visible_bounds(&mut self, key: BatchKey, ordering: Bounds, visible: Bounds) {
        if ordering != visible {
            self.trace_bounds.push((self.len as u32, visible));
        }
        self.push(key, ordering);
    }

    pub fn finish(&mut self) {
        if !self.changed && self.len == self.items.len() {
            return;
        }
        self.items.truncate(self.len);
        self.permutation.clear();
        self.batches.clear();
        self.breaks = BatchBreakCounts::default();
        let mut start = 0;
        let mut reason = None;
        while let Some(first) = self.items.get(start) {
            let mut end = start + 1;
            let mut next_reason = None;
            while let Some(next) = self.items.get(end) {
                next_reason = first.key.segment_break(next.key);
                if next_reason.is_some() {
                    break;
                }
                end += 1;
            }
            self.order_segment(start, end, reason);
            start = end;
            reason = next_reason;
        }
    }

    fn order_segment(&mut self, start: usize, end: usize, reason: Option<BatchBreakReason>) {
        let items = &self.items[start..end];
        let first = items[0].key;
        let batch_start = self.permutation.len() as u32;
        if items.iter().all(|item| first.same_draw_state(item.key)) {
            self.permutation.extend(start as u32..end as u32);
            self.start_batch(first, batch_start, reason);
            return;
        }

        self.tree.clear();
        self.scissors.clear();
        self.keys.clear();
        const COALESCE_RUN_THRESHOLD: usize = 64;
        const COALESCE_CHUNK_LEN: usize = 256;
        let mut offset = 0;
        while offset < items.len() {
            let item = items[offset];
            let scissor = item.key.scissor.map_or(0, |rect| {
                let next = self.scissors.len() as u32 + 1;
                *self.scissors.entry(rect).or_insert(next)
            });
            let ordering = item.key.ordering_key(scissor);
            if !item.key.opaque_cover {
                let mut run_end = offset + 1;
                while run_end < items.len()
                    && !items[run_end].key.opaque_cover
                    && item.key.same_draw_state(items[run_end].key)
                {
                    run_end += 1;
                }
                if run_end - offset >= COALESCE_RUN_THRESHOLD {
                    let mut chunk = offset;
                    while chunk < run_end {
                        let mut bounds = items[chunk].bounds;
                        let mut chunk_end = chunk + 1;
                        let limit = (chunk + COALESCE_CHUNK_LEN).min(run_end);
                        // Only coalesce consecutive items that touch or overlap the running chunk
                        // so disjoint sparse clusters cannot synthesize a false bridge over a gap.
                        while chunk_end < limit {
                            let next_bounds = items[chunk_end].bounds;
                            if !bounds.is_empty()
                                && !next_bounds.is_empty()
                                && !bounds.overlaps(next_bounds)
                            {
                                break;
                            }
                            bounds = bounds.union(next_bounds);
                            chunk_end += 1;
                        }
                        let key = self
                            .tree
                            .insert_run(bounds, &items[chunk..chunk_end], ordering);
                        self.keys
                            .push((key, (start + chunk) as u32, (chunk_end - chunk) as u32));
                        chunk = chunk_end;
                    }
                    offset = run_end;
                    continue;
                }
                // Insert short runs in one pass without rescanning the suffix.
                for (idx, entry) in items[offset..run_end].iter().enumerate() {
                    let key = self.tree.insert(entry.bounds, ordering, false);
                    self.keys.push((key, (start + offset + idx) as u32, 1));
                }
                offset = run_end;
                continue;
            }
            let key = self.tree.insert(item.bounds, ordering, true);
            self.keys.push((key, (start + offset) as u32, 1));
            offset += 1;
        }
        // Original indices break equal-key ties in paint order.
        self.keys.sort_unstable();
        for offset in 0..self.keys.len() {
            let (order, index, count) = self.keys[offset];
            let key = self.items[index as usize].key;
            let batch_offset = self.permutation.len() as u32;
            self.permutation.extend(index..index + count);
            if let Some(last) = self.batches.last_mut()
                && last.key.same_draw_state(key)
                && last.end > batch_start
            {
                last.end += count;
            } else {
                let reason = if offset == 0 {
                    reason
                } else {
                    Some(self.keys[offset - 1].0.boundary_reason(order))
                };
                self.start_batch(key, batch_offset, reason);
            }
        }
    }

    fn start_batch(&mut self, key: BatchKey, start: u32, reason: Option<BatchBreakReason>) {
        if let Some(reason) = reason {
            self.breaks.record(reason);
        }
        self.batches.push(Batch {
            key,
            start,
            end: self.permutation.len() as u32,
            reason,
        });
    }

    pub fn trace(&self) -> impl Iterator<Item = BatchBreak> + '_ {
        self.batches.iter().filter_map(|batch| {
            let reason = batch.reason?;
            let bounds = self.permutation[batch.start as usize..batch.end as usize]
                .iter()
                .map(|&index| {
                    self.trace_bounds
                        .binary_search_by_key(&index, |(index, _)| *index)
                        .map_or(self.items[index as usize].bounds, |entry| {
                            self.trace_bounds[entry].1
                        })
                })
                .reduce(Bounds::union)?;
            Some(BatchBreak {
                instance_start: batch.start,
                reason,
                bounds: Rect::new(
                    bounds.min[0],
                    bounds.min[1],
                    bounds.max[0] - bounds.min[0],
                    bounds.max[1] - bounds.min[1],
                ),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_glyph_page_changes_keep_the_material_pipeline() {
        let a = DrawPipeline::MaterialGlyph(1, 7);
        assert_eq!(
            a.binding_change(DrawPipeline::MaterialGlyph(2, 7)),
            BatchBreakReason::TextureOrAtlasPage
        );
        assert_eq!(
            a.binding_change(DrawPipeline::MaterialGlyph(1, 8)),
            BatchBreakReason::PipelineKind
        );
    }

    fn bounds(x: f32) -> Bounds {
        Bounds::from_rect(Rect::new(x, 0.0, 8.0, 8.0))
    }

    impl BoundsTree {
        fn insert_pipeline(&mut self, bounds: Bounds, op: PreparedOp) -> Key {
            self.insert(bounds, BatchKey::new(op, 0).ordering_key(0), false)
        }
    }

    #[test]
    fn coalesces_disjoint_primitives_and_keeps_backdrop_and_material_barriers() {
        let mut batcher = Batcher::default();
        batcher.begin();
        for (op, x) in [
            (Draw(DrawPipeline::Quad), 0.0),
            (Draw(DrawPipeline::Sprite(7)), 0.0),
            (Draw(DrawPipeline::Quad), 20.0),
            (PreparedOp::Backdrop(7), 120.0),
            (Draw(DrawPipeline::Sprite(7)), 30.0),
            (Draw(DrawPipeline::Quad), 30.0),
            (Draw(DrawPipeline::Custom(1)), 120.0),
            (Draw(DrawPipeline::Quad), 70.0),
        ] {
            let mut key = BatchKey::new(op, 0);
            key.barrier |= matches!(op, Draw(DrawPipeline::Custom(_)));
            batcher.push(key, bounds(x));
        }
        batcher.finish();
        assert_eq!(batcher.permutation, [0, 2, 1, 3, 4, 5, 6, 7]);
        assert_eq!(batcher.batches.len(), 7);
        assert_eq!(batcher.batches[0].end, 2);
    }

    #[test]
    fn coalesces_disjoint_external_textures_and_quads() {
        let mut batcher = Batcher::default();
        batcher.begin();
        for (op, x) in [
            (Draw(DrawPipeline::Quad), 0.0),
            (Draw(DrawPipeline::External(7)), 20.0),
            (Draw(DrawPipeline::Quad), 40.0),
            (Draw(DrawPipeline::External(7)), 60.0),
            (Draw(DrawPipeline::Quad), 80.0),
            (Draw(DrawPipeline::External(9)), 100.0),
        ] {
            batcher.push(BatchKey::new(op, 0), bounds(x));
        }
        batcher.finish();

        assert_eq!(batcher.permutation, [0, 2, 4, 1, 3, 5]);
        let batches: Vec<_> = batcher
            .batches
            .iter()
            .map(|batch| (batch.key.op, batch.start..batch.end))
            .collect();
        assert_eq!(
            batches,
            [
                (Draw(DrawPipeline::Quad), 0..3),
                (Draw(DrawPipeline::External(7)), 3..5),
                (Draw(DrawPipeline::External(9)), 5..6),
            ]
        );
        assert_eq!(batcher.breaks.count(BatchBreakReason::Barrier), 0);
        assert_eq!(
            batcher.breaks.count(BatchBreakReason::TextureOrAtlasPage),
            1
        );
    }

    #[test]
    fn keeps_paint_order_where_external_textures_and_quads_overlap() {
        let mut batcher = Batcher::default();
        batcher.begin();
        for (op, x) in [
            (Draw(DrawPipeline::External(7)), 0.0),
            (Draw(DrawPipeline::Quad), 0.0),
            (Draw(DrawPipeline::External(7)), 20.0),
            (Draw(DrawPipeline::Quad), 40.0),
            (Draw(DrawPipeline::External(7)), 0.0),
        ] {
            batcher.push(BatchKey::new(op, 0), bounds(x));
        }
        batcher.finish();

        assert_eq!(batcher.permutation, [3, 0, 2, 1, 4]);
        assert_eq!(batcher.breaks.count(BatchBreakReason::OverlapOrder), 1);
    }

    #[test]
    fn layer_placeholders_and_scope_changes_split_batches() {
        let mut batcher = Batcher::default();
        let quad = BatchKey::new(Draw(DrawPipeline::Quad), 0);
        assert_eq!(quad.scope, 0);
        let scoped_quad = BatchKey { scope: 1, ..quad };
        let layer = BatchKey::new(PreparedOp::Layer(1), 0);
        batcher.begin();
        for (key, x) in [
            (BatchKey::new(Draw(DrawPipeline::Sprite(7)), 0), 0.0),
            (layer, 20.0),
            (
                BatchKey {
                    barrier: false,
                    ..layer
                },
                20.0,
            ),
            (quad, 40.0),
            (scoped_quad, 60.0),
            (scoped_quad, 80.0),
            (quad, 100.0),
        ] {
            batcher.push(key, bounds(x));
        }
        batcher.finish();

        assert_eq!(batcher.permutation, [0, 1, 2, 3, 4, 5, 6]);
        let batches: Vec<_> = batcher
            .batches
            .iter()
            .map(|batch| (batch.key, batch.start..batch.end))
            .collect();
        assert_eq!(
            batches,
            [
                (BatchKey::new(Draw(DrawPipeline::Sprite(7)), 0), 0..1),
                (layer, 1..2),
                (layer, 2..3),
                (quad, 3..4),
                (scoped_quad, 4..6),
                (quad, 6..7),
            ]
        );
        assert_eq!(batcher.breaks.count(BatchBreakReason::Barrier), 5);
    }

    #[test]
    fn planar_rows_coalesce_transforms_scissors_and_simple_quads() {
        const ROWS: usize = 32;
        let first = BatchKey::new(Draw(DrawPipeline::SimpleQuad), 0);
        let transformed = BatchKey::new(Draw(DrawPipeline::Quad), 1);
        let material = BatchKey::new(Draw(DrawPipeline::Custom(1)), 0);
        let left_scissor = BatchKey {
            scissor: Some(HardwareScissor::Pixels([0, 0, 256, 8])),
            ..material
        };
        let right_scissor = BatchKey {
            scissor: Some(HardwareScissor::Pixels([0, 8, 256, 8])),
            ..material
        };
        let states = [first, transformed, left_scissor, right_scissor];
        let items = (0..ROWS).flat_map(|row| {
            states.into_iter().enumerate().map(move |(i, key)| {
                let bounds = Bounds::from_rect(Rect::new(
                    row as f32 * 8.0,
                    if i % 2 == 0 { 0.0 } else { 8.0 },
                    8.0,
                    8.0,
                ));
                Item { key, bounds }
            })
        });
        // Every adjacent pair changed transform or scissor in the old segmenter.
        let old_draws = 1 + items
            .clone()
            .zip(items.clone().skip(1))
            .filter(|(a, b)| a.key.transform != b.key.transform || a.key.scissor != b.key.scissor)
            .count();
        let mut batcher = Batcher::default();
        for item in items {
            batcher.push(item.key, item.bounds);
        }
        batcher.finish();

        assert_eq!((old_draws, batcher.batches.len()), (128, 4));
        assert_eq!(
            batcher
                .batches
                .iter()
                .map(|batch| batch.key)
                .collect::<Vec<_>>(),
            [first, left_scissor, transformed, right_scissor]
        );
        let mut ranks = [0; ROWS * 4];
        for (rank, &index) in batcher.permutation.iter().enumerate() {
            ranks[index as usize] = rank;
        }
        for row in 0..ROWS {
            assert!(ranks[row * 4] < ranks[row * 4 + 2]);
            assert!(ranks[row * 4 + 1] < ranks[row * 4 + 3]);
        }
        assert_eq!(batcher.breaks.count(BatchBreakReason::Barrier), 0);
        assert_eq!(batcher.breaks.count(BatchBreakReason::HardwareScissor), 1);
        assert_eq!(batcher.breaks.count(BatchBreakReason::TransformChange), 1);
        assert_eq!(batcher.breaks.count(BatchBreakReason::OverlapOrder), 1);
    }

    #[test]
    fn coplanar_transforms_sort_but_changes_to_3d_planes_keep_segments() {
        let flat = BatchKey::new(Draw(DrawPipeline::SimpleQuad), 0);
        let moved = BatchKey::new(Draw(DrawPipeline::Quad), 1);
        let mut batcher = Batcher::default();
        for (non_planar_transform, expected) in [(false, 2), (true, 3), (false, 2)] {
            batcher.begin();
            batcher.push(flat, bounds(0.0));
            batcher.push(
                BatchKey {
                    non_planar_transform,
                    ..moved
                },
                bounds(16.0),
            );
            batcher.push(flat, bounds(32.0));
            batcher.finish();
            assert_eq!(batcher.batches.len(), expected);
            if expected == 3 {
                assert_eq!(batcher.permutation, [0, 1, 2]);
                assert_eq!(batcher.breaks.count(BatchBreakReason::TransformChange), 2);
            } else {
                assert_eq!(batcher.permutation, [0, 2, 1]);
            }
        }
    }

    #[test]
    fn opaque_cover_replaces_tree_queries_without_changing_order_keys() {
        let mut tree = BoundsTree::default();
        let mut reference = BoundsTree::default();
        let mut insert = |tree: &mut BoundsTree, bounds, op, cover| {
            let key = BatchKey::new(op, 0).ordering_key(0);
            let expected = reference.insert(bounds, key, false);
            let actual = tree.insert(bounds, key, cover);
            assert_eq!(actual, expected);
            actual
        };
        for index in 0..256 {
            insert(
                &mut tree,
                bounds(index as f32 * 4.0),
                Draw(DrawPipeline::Glyph(0)),
                false,
            );
        }
        let capacity = tree.nodes.capacity();
        assert!(tree.nodes.len() > 256);

        let full = Bounds::from_rect(Rect::new(0.0, 0.0, 1030.0, 8.0));
        let cover = insert(&mut tree, full, Draw(DrawPipeline::SimpleQuad), true);
        assert_eq!(cover.order, 1);
        assert_eq!(tree.baseline, Some(cover));
        assert_eq!(tree.nodes.len(), 0);
        assert_eq!(tree.nodes.capacity(), capacity);
        assert_eq!(tree.max_overlap(bounds(1029.0)), Some(cover));
        assert_eq!(tree.max_overlap(bounds(1030.0)), None);

        let disjoint = insert(&mut tree, bounds(1032.0), Draw(DrawPipeline::Quad), false);
        assert_eq!(disjoint.order, 0);
        let partial = insert(&mut tree, full, Draw(DrawPipeline::Quad), true);
        assert_eq!(partial.order, 1);
        assert_eq!(tree.baseline, Some(cover));
        assert_eq!(tree.max_overlap(bounds(16.0)), Some(partial));
        let expanded = full.union(bounds(1032.0));
        let cover = insert(&mut tree, expanded, Draw(DrawPipeline::SimpleQuad), true);
        assert_eq!(cover.order, 2);
        assert_eq!(tree.baseline, Some(cover));
        assert_eq!(tree.nodes.len(), 0);

        tree.clear();
        assert_eq!(tree.max_overlap(full), None);
    }

    #[test]
    fn malformed_and_degenerate_bounds_have_no_coverage() {
        let cover = bounds(0.0);
        for empty in [
            Bounds {
                min: [f32::NAN, 2.0],
                max: [4.0, 6.0],
            },
            Bounds::from_rect(Rect::new(4.0, 2.0, -2.0, 4.0)),
            Bounds::from_rect(Rect::new(2.0, 2.0, 0.0, 4.0)),
        ] {
            assert!(empty.is_empty());
            assert!(empty.intersection(cover).is_empty());
            assert_eq!(empty.union(cover), cover);
            assert_eq!(cover.union(empty), cover);

            let mut tree = BoundsTree::default();
            tree.insert_pipeline(empty, Draw(DrawPipeline::Glyph(0)));
            assert_eq!(
                tree.insert_pipeline(cover, Draw(DrawPipeline::Sprite(0)))
                    .order,
                0
            );
            assert_eq!(
                tree.insert_pipeline(empty, Draw(DrawPipeline::Quad)).order,
                0
            );
            assert_eq!(tree.nodes.len(), 1);
        }
    }

    #[test]
    fn overflowed_rect_edges_preserve_overlap_with_finite_metrics() {
        let overflowed = Bounds::from_rect(Rect::new(f32::MAX / 2.0, f32::MIN, f32::MAX, f32::MAX));
        let cover = Bounds {
            min: [f32::MAX * 0.75, -8.0],
            max: [f32::MAX, 0.0],
        };
        assert_eq!(overflowed.intersection(cover), cover);
        assert!(overflowed.center(0).is_finite());
        assert!(overflowed.area().is_finite());
        assert!(overflowed.half_perimeter().is_finite());

        let wide = Bounds {
            min: [f32::MIN, 0.0],
            max: [f32::MAX, 1.0],
        };
        let taller = Bounds {
            max: [f32::MAX, 2.0],
            ..wide
        };
        assert_eq!(wide.enlargement(taller), 1.0);

        let mut tree = BoundsTree::default();
        tree.insert_pipeline(overflowed, Draw(DrawPipeline::Glyph(0)));
        assert_eq!(
            tree.insert_pipeline(cover, Draw(DrawPipeline::Quad)).order,
            1
        );
    }

    #[test]
    fn huge_concentric_bounds_split_by_edges_and_preserve_overlap_order() {
        let concentric = |size: u16| {
            let radius = f32::from(size) * (f32::MAX / 512.0);
            Bounds {
                min: [-radius; 2],
                max: [radius; 2],
            }
        };
        let mut tree = BoundsTree::default();
        let mut inserted = Vec::new();
        let mut insert = |tree: &mut BoundsTree, size| {
            let index = inserted.len() as u32;
            let op = if index.is_multiple_of(2) {
                Draw(DrawPipeline::Glyph(0))
            } else {
                Draw(DrawPipeline::Quad)
            };
            let key = tree.insert_pipeline(concentric(size), op);
            assert_eq!(key.order, index.div_ceil(2));
            inserted.push((size, key));
        };
        for size in [13, 1, 12, 2, 11, 3, 10, 4, 9, 5, 8, 6, 7] {
            insert(&mut tree, size);
        }

        let root = &tree.nodes[tree.root.unwrap() as usize];
        let smaller_half = root
            .children()
            .iter()
            .map(|&index| tree.nodes[index as usize].bounds.max[0])
            .min_by(f32::total_cmp);
        assert_eq!(smaller_half, Some(concentric(6).max[0]));

        for index in 0..256 {
            insert(&mut tree, 14 + (index * 73) % 256);
        }
        insert(&mut tree, 1);
        for size in (2..270).step_by(7) {
            let probe = Bounds {
                min: [concentric(size).max[0], -1.0],
                max: [f32::MAX, 1.0],
            };
            let expected = inserted
                .iter()
                .filter(|&&(prior, _)| prior > size)
                .map(|&(_, key)| key)
                .max();
            assert_eq!(tree.max_overlap(probe), expected);
        }
    }

    #[test]
    fn overlap_search_does_not_enqueue_disjoint_children() {
        let mut tree = BoundsTree::default();
        for index in 0..MAX_CHILDREN {
            tree.insert_pipeline(bounds(index as f32 * 16.0), Draw(DrawPipeline::Quad));
        }
        tree.search = Vec::with_capacity(1);
        let capacity = tree.search.capacity();
        assert_eq!(
            tree.max_overlap(bounds(0.0)),
            Some(BatchKey::new(Draw(DrawPipeline::Quad), 0).ordering_key(0))
        );
        assert_eq!(tree.search.capacity(), capacity);
    }

    #[test]
    fn preserves_intersecting_pairs_after_branch_expansion_and_reuse() {
        let mut batcher = Batcher::default();
        let mut input = Vec::new();
        for i in 0..148 {
            let x = (i * 17 % 113) as f32;
            input.push((
                bounds(x),
                if i % 2 == 0 {
                    Draw(DrawPipeline::Quad)
                } else {
                    Draw(DrawPipeline::Glyph(i % 3))
                },
            ));
        }
        for items in [&input[..], &input[..], &input[3..]] {
            batcher.begin();
            for &(bounds, op) in items {
                batcher.push(BatchKey::new(op, 0), bounds);
            }
            batcher.finish();
            let mut ranks = vec![0; items.len()];
            for (rank, &item) in batcher.permutation.iter().enumerate() {
                ranks[item as usize] = rank;
            }
            for i in 0..items.len() {
                for j in i + 1..items.len() {
                    if items[i].0.overlaps(items[j].0) {
                        assert!(ranks[i] < ranks[j]);
                    }
                }
            }
        }
    }

    #[test]
    fn row_major_grid_keeps_leaves_at_a_bounded_depth_and_preserves_overlap_order() {
        const SIDE: usize = 100;
        let rebuild = |batcher: &mut Batcher, first_x: f32| {
            batcher.begin();
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let left = if (x, y) == (0, 0) {
                        first_x
                    } else {
                        x as f32 * 10.0
                    };
                    let bounds = Bounds::from_rect(Rect::new(left, y as f32 * 10.0, 12.0, 12.0));
                    let op = if (x + y).is_multiple_of(2) {
                        Draw(DrawPipeline::Glyph(0))
                    } else {
                        Draw(DrawPipeline::Quad)
                    };
                    batcher.push(BatchKey::new(op, 0), bounds);
                }
            }
            batcher.finish();
        };
        let mut batcher = Batcher::default();
        rebuild(&mut batcher, 0.0);
        rebuild(&mut batcher, -32.0);
        assert_eq!(batcher.permutation.first(), Some(&1));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let allocations = allocation_counter::measure(|| rebuild(&mut batcher, 0.0));
            assert_eq!(allocations.count_total, 0);
        }
        #[cfg(target_arch = "wasm32")]
        rebuild(&mut batcher, 0.0);

        let tree = &batcher.tree;
        let root = tree.root.unwrap();
        let mut stack = vec![(root, 1)];
        let mut height = 0;
        let mut min_depth = usize::MAX;
        let mut leaves = 0;
        while let Some((index, depth)) = stack.pop() {
            let node = &tree.nodes[index as usize];
            if node.is_leaf() {
                height = height.max(depth);
                min_depth = min_depth.min(depth);
                leaves += 1;
            } else {
                let children = node.children();
                let min_children = if index == root { 2 } else { MIN_CHILDREN };
                assert!((min_children..=MAX_CHILDREN).contains(&children.len()));
                let (&max_child, others) = children.split_last().unwrap();
                assert_eq!(tree.nodes[max_child as usize].max_key, node.max_key);
                assert!(
                    others
                        .iter()
                        .all(|&child| { tree.nodes[child as usize].max_key <= node.max_key })
                );
                stack.extend(children.iter().map(|&child| (child, depth + 1)));
            }
        }
        assert!(height <= 6, "grid R-tree height is {height}");
        assert_eq!(height, min_depth, "all leaves must have the same depth");
        assert_eq!(leaves, SIDE * SIDE);
        assert_eq!(batcher.permutation.len(), SIDE * SIDE);

        let mut ranks = vec![0; SIDE * SIDE];
        for (rank, &item) in batcher.permutation.iter().enumerate() {
            ranks[item as usize] = rank;
        }
        for y in 0..SIDE {
            for x in 0..SIDE {
                let rank = ranks[y * SIDE + x];
                if x > 0 {
                    assert!(ranks[y * SIDE + x - 1] < rank);
                }
                if y > 0 {
                    for prior_x in x.saturating_sub(1)..=(x + 1).min(SIDE - 1) {
                        assert!(ranks[(y - 1) * SIDE + prior_x] < rank);
                    }
                }
            }
        }
    }

    #[test]
    fn coalesced_homogeneous_runs_preserve_overlap_order_and_keep_tree_compact() {
        let mut batcher = Batcher::default();
        batcher.begin();
        // Background quad, 1,000 overlapping custom-material wire segments, then 200 foreground cards.
        let bg = Bounds::from_rect(Rect::new(0.0, 0.0, 1280.0, 800.0));
        batcher.push(BatchKey::new(Draw(DrawPipeline::Quad), 0), bg);
        for i in 0..1_000 {
            let x = (i % 50) as f32 * 24.0;
            let y = (i / 50) as f32 * 36.0;
            batcher.push(
                BatchKey::new(Draw(DrawPipeline::Custom(7)), 0),
                Bounds::from_rect(Rect::new(x, y, 48.0, 32.0)),
            );
        }
        for i in 0..200 {
            let x = (i % 20) as f32 * 60.0;
            let y = (i / 20) as f32 * 70.0;
            batcher.push(
                BatchKey::new(Draw(DrawPipeline::Quad), 0),
                Bounds::from_rect(Rect::new(x, y, 80.0, 48.0)),
            );
        }
        batcher.finish();

        assert_eq!(batcher.permutation.len(), 1_201);
        assert_eq!(batcher.batches.len(), 3);
        // Background (0) precedes all 1,000 wires (1..=1000) which precede all 200 cards (1001..=1200).
        assert_eq!(batcher.permutation[0], 0);
        assert!(batcher.permutation[1..=1000].iter().copied().eq(1..=1000));
        assert!(
            batcher.permutation[1001..=1200]
                .iter()
                .copied()
                .eq(1001..=1200)
        );
        // Contiguous overlapping runs (20 wire rows + 10 card rows) coalesce without bridging the
        // 4px gaps between rows, keeping the R-tree tiny instead of inserting 1,201 individual leaves.
        assert!(
            batcher.tree.nodes.len() < 64,
            "expected compact coalesced R-tree, got {} nodes",
            batcher.tree.nodes.len()
        );
    }

    #[test]
    fn sparse_alternating_long_runs_do_not_create_false_overlap_batches() {
        let mut batcher = Batcher::default();
        batcher.begin();
        for _ in 0..50 {
            for j in 0..64 {
                let x = if j % 2 == 0 { 0.0 } else { 20.0 };
                batcher.push(
                    BatchKey::new(Draw(DrawPipeline::Custom(1)), 0),
                    Bounds::from_rect(Rect::new(x, 0.0, 1.0, 4.0)),
                );
            }
            batcher.push(
                BatchKey::new(Draw(DrawPipeline::Custom(2)), 0),
                Bounds::from_rect(Rect::new(10.0, 0.0, 1.0, 4.0)),
            );
        }
        batcher.finish();
        assert_eq!(batcher.permutation.len(), 50 * 65);
        assert_eq!(
            batcher.batches.len(),
            2,
            "sparse alternating runs must not synthesize false overlap across empty gap"
        );
    }

    #[test]
    fn coalesce_threshold_boundaries_preserve_overlap_order() {
        for run_len in [1usize, 63, 64, 65, 255, 256, 257] {
            let mut batcher = Batcher::default();
            batcher.begin();
            let bg = Bounds::from_rect(Rect::new(0.0, 0.0, 600.0, 40.0));
            batcher.push(BatchKey::new(Draw(DrawPipeline::Quad), 0), bg);
            for i in 0..run_len {
                let x = i as f32 * 2.0;
                batcher.push(
                    BatchKey::new(Draw(DrawPipeline::Custom(3)), 0),
                    Bounds::from_rect(Rect::new(x, 4.0, 6.0, 8.0)),
                );
            }
            batcher.push(BatchKey::new(Draw(DrawPipeline::Quad), 0), bg);
            batcher.finish();
            assert_eq!(batcher.permutation.len(), run_len + 2);
            assert_eq!(batcher.batches.len(), 3);
            assert_eq!(batcher.permutation[0], 0);
            assert!(
                batcher.permutation[1..=run_len]
                    .iter()
                    .copied()
                    .eq(1..=run_len as u32)
            );
            assert_eq!(batcher.permutation[run_len + 1], (run_len + 1) as u32);
        }
    }

    #[test]
    fn l_shaped_overlapping_long_runs_do_not_create_false_corner_overlap() {
        for run_len in [1usize, 63, 64, 65, 255, 256, 257] {
            for corner_first in [false, true] {
                let mut batcher = Batcher::default();
                batcher.begin();
                for _ in 0..8 {
                    if corner_first {
                        batcher.push(
                            BatchKey::new(Draw(DrawPipeline::Custom(2)), 0),
                            Bounds::from_rect(Rect::new(10.0, 10.0, 2.0, 2.0)),
                        );
                    }
                    for j in 0..run_len {
                        let rect = if j % 2 == 0 {
                            Rect::new(0.0, 0.0, 20.0, 2.0)
                        } else {
                            Rect::new(0.0, 0.0, 2.0, 20.0)
                        };
                        batcher.push(
                            BatchKey::new(Draw(DrawPipeline::Custom(1)), 0),
                            Bounds::from_rect(rect),
                        );
                    }
                    if !corner_first {
                        batcher.push(
                            BatchKey::new(Draw(DrawPipeline::Custom(2)), 0),
                            Bounds::from_rect(Rect::new(10.0, 10.0, 2.0, 2.0)),
                        );
                    }
                }
                batcher.finish();
                assert_eq!(batcher.permutation.len(), 8 * (run_len + 1));
                assert_eq!(
                    batcher.batches.len(),
                    2,
                    "L-shaped run (len={run_len}, corner_first={corner_first}) must not synthesize false corner overlap"
                );
            }
        }
    }
}
