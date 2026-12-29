use super::*;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
struct Padding {
    before: f64,
    after: f64,
}
#[derive(Default, Debug, Clone, Copy)]
struct Intrinsic {
    before: f64,
    total: f64,
}
impl From<&RowHeightBreakdown> for Intrinsic {
    fn from(row: &RowHeightBreakdown) -> Self {
        Self {
            before: row.content_bands_before_f64(),
            total: row.intrinsic_height_f64(),
        }
    }
}
#[derive(Debug, Default, Clone, Copy)]
struct Group {
    lines: [Option<usize>; 2],
    previous: [Option<usize>; 2],
    height: [Intrinsic; 2],
    padding: [Padding; 2],
}
impl Group {
    fn solve(
        &mut self,
        index: usize,
        ns: Namespace,
        mut publish: impl FnMut(usize, BlockId, Option<BlockBand>),
    ) {
        let [a, b] = self.height;
        let height = a.total.max(b.total);
        for side in 0..2 {
            let line = self.lines[side];
            let h = self.height[side];
            let pad = height - h.total;
            let before = if line.is_some() {
                (a.before.max(b.before) - h.before).min(pad)
            } else {
                0.
            };
            let next = Padding {
                before,
                after: pad - before,
            };
            let old = std::mem::replace(&mut self.padding[side], next);
            let after = line
                .or(self.previous[side])
                .map_or(BlockPlacement::DocumentStart, BlockPlacement::AfterLine);
            for (part, prev, now, p) in [
                (
                    0,
                    old.before,
                    next.before,
                    BlockPlacement::BeforeLine(line.unwrap_or(0)),
                ),
                (1, old.after, next.after, after),
            ] {
                if prev == now {
                    continue;
                }
                let id = ns.id(index * 2 + part);
                let band = (now > 0.).then(|| {
                    BlockBand::new_exact(id, ns.owner(), p, now)
                        .expect("finite row height")
                        .with_kind(BlockBandKind::AlignmentPadding)
                        .with_order(i32::MAX)
                });
                publish(side, id, band);
            }
        }
    }
}
#[derive(Default, Debug)]
struct Geometry {
    generation: u64,
    rows: Vec<usize>,
}
impl Geometry {
    fn reset(&mut self, v: &EditorView) {
        self.generation = v.intrinsic_geometry_gen();
        self.rows.clear();
        self.rows.resize(v.rope().line_count(), usize::MAX);
    }
}
const MAX_ALIGNMENT_GROUPS: usize = 250_000;

/// Optional palette and memory budget for paired projections.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct AlignmentOptions {
    /// Follow the editor background when absent.
    pub theme: Option<DiffTheme>,
    /// Maximum exact groups. Values above 250,000 are capped.
    pub max_alignment_groups: usize,
}
impl Default for AlignmentOptions {
    fn default() -> Self {
        Self {
            theme: None,
            max_alignment_groups: MAX_ALIGNMENT_GROUPS,
        }
    }
}
/// Owns two independent sets of decorations and a correspondence between rows.
/// Prepare both panes through this coordinator, then call `paint_prepared`.
#[derive(Debug)]
pub struct SideBySideDiffCoordinator {
    ns: Namespace,
    doc: Rc<DiffDocument>,
    handles: Option<[Handles; 2]>,
    geometry: [Geometry; 2],
    groups: Vec<Group>,
    dirty: Vec<usize>,
    coarse: bool,
    bindings: [EditorAttachment; 2],
    visited: usize,
    published: usize,
}
impl SideBySideDiffCoordinator {
    /// Install removable chrome on views containing the compared snapshots.
    pub fn attach(
        doc: DiffDocument,
        left: &mut EditorView,
        right: &mut EditorView,
    ) -> Result<Self, DiffError> {
        Self::attach_with_theme(doc, left, right, None)
    }
    /// Supply an explicit palette or follow each editor's background with `None`.
    pub fn attach_with_theme(
        doc: DiffDocument,
        left: &mut EditorView,
        right: &mut EditorView,
        theme: impl Into<Option<DiffTheme>>,
    ) -> Result<Self, DiffError> {
        Self::attach_with_options(
            doc,
            left,
            right,
            AlignmentOptions {
                theme: theme.into(),
                ..Default::default()
            },
        )
    }
    /// Select an exact alignment budget before allocating group or row maps.
    pub fn attach_with_options(
        doc: DiffDocument,
        left: &mut EditorView,
        right: &mut EditorView,
        options: AlignmentOptions,
    ) -> Result<Self, DiffError> {
        let AlignmentOptions {
            theme,
            max_alignment_groups,
        } = options;
        let bindings = [left.attachment(), right.attachment()];
        if !bindings.iter().all(EditorAttachment::is_current)
            || left.rope() != doc.base()
            || right.rope() != doc.target()
        {
            return Err(DiffError::StaleSnapshot);
        }
        // One group for each base row, plus unmatched target rows. Check
        // before allocating either the row maps or the per-group geometry.
        let limit = max_alignment_groups.min(MAX_ALIGNMENT_GROUPS);
        let base_rows = count(&doc.base);
        let caret_rows =
            (doc.base.line_count() - base_rows).max(doc.target.line_count() - count(&doc.target));
        let coarse = doc.was_truncated()
            || base_rows + caret_rows > limit
            || doc.target.line_count() > limit
            || doc
                .hunks()
                .iter()
                .try_fold(
                    limit.saturating_sub(base_rows + caret_rows),
                    |remaining, h| {
                        remaining
                            .checked_sub(h.target_lines.len().saturating_sub(h.base_lines.len()))
                    },
                )
                .is_none();
        let ns = Namespace::new();
        let doc = Rc::new(doc);
        let handles = [
            Handles::attach(left, doc.clone(), true, ns, false, theme),
            Handles::attach(right, doc.clone(), false, ns, false, theme),
        ];
        Ok(Self {
            ns,
            doc,
            handles: Some(handles),
            geometry: Default::default(),
            groups: Vec::new(),
            dirty: Vec::new(),
            coarse,
            bindings,
            visited: 0,
            published: 0,
        })
    }
    /// Logical groups evaluated during the latest coordinated frame.
    pub fn visited_groups(&self) -> usize {
        self.visited
    }
    /// Padding reservations emitted or removed during the latest frame.
    pub fn published_bands(&self) -> usize {
        self.published
    }
    fn valid(&self, left: &EditorView, right: &EditorView) -> bool {
        self.handles.is_some() && self.bindings[0].matches(left) && self.bindings[1].matches(right)
    }
    /// Owner of this coordinator's padding only.
    pub fn owner(&self) -> BlockOwnerId {
        self.ns.owner()
    }
    /// Immutable comparison behind both panes.
    pub fn document(&self) -> &DiffDocument {
        &self.doc
    }
    fn group_top(&self, v: &EditorView, side: usize, index: usize) -> Option<f64> {
        let group = &self.groups[index];
        let Some(line) = group.lines[side] else {
            return v.block_band_top(self.ns.id(index * 2 + 1));
        };
        let vp = v.viewport();
        let row = vp.folds().doc_line_to_visible(line);
        // BOF gaps live inside the first projected row.
        if row == 0 && index > 0 {
            let prev = index - 1;
            return Some(
                v.block_band_top(self.ns.id(prev * 2 + 1))? + self.groups[prev].padding[side].after,
            );
        }
        Some(vp.extents().line_offset(row))
    }
    fn mapped_offset(&self, from: &EditorView, to: &EditorView, side: usize) -> Option<f64> {
        let y = from.scroll_offset().1;
        let vp = from.viewport();
        let count = vp.folds().visible_line_count(from.rope().line_count());
        let row = vp.extents().line_at_offset(y, count);
        let line = vp.folds().visible_line_to_doc(row);
        // Several gap groups can share a single physical row, including
        // leading DocumentStart reservations and folded runs.
        if !self.coarse
            && let Some((band, top)) = from.block_band_at_offset(y)
            && band.owner() == self.owner()
            && let Some(index) = band
                .id()
                .get()
                .checked_sub(self.ns.0)
                .map(|n| (n / 2) as usize)
            && self
                .groups
                .get(index)
                .is_some_and(|g| g.lines[side].is_none())
        {
            return Some(self.group_top(to, 1 - side, index)? + (y - top));
        }
        let i = *self.geometry[side].rows.get(line)?;
        let group = self.groups.get(i)?;
        if group.lines[side] != Some(line) {
            return None;
        }
        let top = self.group_top(from, side, i)?;
        if y < top {
            return None;
        }
        Some(self.group_top(to, 1 - side, i)? + (y - top))
    }
    /// Map the leader's group and intra-group offset onto the other pane.
    pub fn sync_scroll(
        &self,
        leader: DiffPane,
        left: &mut EditorView,
        right: &mut EditorView,
    ) -> bool {
        if !self.valid(left, right) {
            return false;
        }
        let (from, to, side) = match leader {
            DiffPane::Left => (left, right, 0),
            DiffPane::Right => (right, left, 1),
        };
        let (x, y) = to.scroll_offset();
        let next = self
            .mapped_offset(from, to, side)
            .unwrap_or(from.scroll_offset().1);
        if y != next {
            to.set_scroll(x, next);
        }
        true
    }
    /// Settle newly visible paragraphs without granting additional offscreen
    /// work. A failed publication never advances the geometry journal cursor.
    pub fn prepare_frame(
        &mut self,
        leader: DiffPane,
        left: &mut EditorView,
        right: &mut EditorView,
        bounds: [Rect; 2],
        cache: &mut TextLayoutCache,
    ) -> Result<u64, DiffError> {
        if !self.sync_scroll(leader, left, right) {
            return Err(DiffError::StaleSnapshot);
        }
        self.visited = 0;
        self.published = 0;
        left.prepare_frame(bounds[0], cache);
        right.prepare_frame(bounds[1], cache);
        let mut rounds = 0;
        for _ in 0..4 {
            let views = [&*left, &*right];
            let changed = self.groups.is_empty()
                || self
                    .geometry
                    .iter()
                    .zip(views)
                    .any(|(g, v)| g.generation != v.intrinsic_geometry_gen());
            if changed {
                if self.coarse
                    || self.groups.is_empty()
                    || self
                        .geometry
                        .iter()
                        .zip(views)
                        .any(|(g, v)| v.intrinsic_changes_since(g.generation).is_none())
                {
                    self.rebuild([left, right])?;
                } else {
                    self.update([left, right])?;
                }
                rounds += 1;
            }
            self.sync_scroll(leader, left, right);
            if !changed
                && left.scroll_offset() == left.snapshot().scroll_offset()
                && right.scroll_offset() == right.snapshot().scroll_offset()
            {
                return Ok(rounds);
            }
            for (v, b) in [&mut *left, &mut *right].into_iter().zip(bounds) {
                v.record_alignment_rounds(u64::from(changed));
                v.reproject_without_new_measurements(b, cache);
            }
            if self
                .geometry
                .iter()
                .zip([&*left, &*right])
                .all(|(g, v)| g.generation == v.intrinsic_geometry_gen())
            {
                self.sync_scroll(leader, left, right);
                if left.scroll_offset() == left.snapshot().scroll_offset()
                    && right.scroll_offset() == right.snapshot().scroll_offset()
                {
                    return Ok(rounds);
                }
            }
        }
        Err(DiffError::AlignmentUnsettled)
    }
    fn rebuild(&mut self, views: [&mut EditorView; 2]) -> Result<(), DiffError> {
        let mut geometry = [Geometry::default(), Geometry::default()];
        let mut groups = Vec::new();
        let mut bands = [Vec::new(), Vec::new()];
        if self.coarse {
            let heights = [
                views[0].intrinsic_document_height(),
                views[1].intrinsic_document_height(),
            ];
            let side = usize::from(heights[1] < heights[0]);
            let delta = (heights[0] - heights[1]).abs();
            if delta > 0. {
                bands[side].push(
                    BlockBand::new_exact(
                        self.ns.id(0),
                        self.owner(),
                        BlockPlacement::DocumentEnd,
                        delta,
                    )
                    .ok_or(DiffError::BandRejected)?
                    .with_kind(BlockBandKind::AlignmentPadding),
                );
            }
            for (g, v) in geometry.iter_mut().zip(&views) {
                g.generation = v.intrinsic_geometry_gen();
            }
            groups.push(Group::default());
        } else {
            for (g, v) in geometry.iter_mut().zip(&views) {
                g.reset(v);
            }
            let mut previous = [None; 2];
            let mut add = |ranges: [Range<usize>; 2]| {
                for i in 0..ranges[0].len().max(ranges[1].len()) {
                    let mut group = Group {
                        previous,
                        ..Group::default()
                    };
                    for side in 0..2 {
                        let v = &views[side];
                        let folds = v.viewport().folds();
                        let line = ranges[side].start + i;
                        if line >= ranges[side].end || folds.is_line_hidden(line) {
                            continue;
                        }
                        geometry[side].rows[line] = groups.len();
                        group.lines[side] = Some(line);
                        previous[side] = Some(line);
                        group.height[side] =
                            Intrinsic::from(&v.row_height_breakdown(line).unwrap());
                    }
                    if group.lines != [None; 2] {
                        groups.push(group)
                    }
                }
            };
            let mut start = [0, 0];
            for h in self.doc.hunks() {
                add([start[0]..h.base_lines.start, start[1]..h.target_lines.start]);
                add([h.base_lines.clone(), h.target_lines.clone()]);
                start = [h.base_lines.end, h.target_lines.end];
            }
            add([
                start[0]..self.doc.base.line_count(),
                start[1]..self.doc.target.line_count(),
            ]);

            for (index, group) in groups.iter_mut().enumerate() {
                group.solve(index, self.ns, |side, _, band| bands[side].extend(band));
            }
        }
        let owner = self.owner();
        let previous = views[0].block_bands(owner).collect();
        let [a, b] = bands;
        let published = a.len() + b.len();
        if !views[0].replace_owner_bands(owner, a) {
            return Err(DiffError::BandRejected);
        }
        if !views[1].replace_owner_bands(owner, b) {
            assert!(views[0].replace_owner_bands(owner, previous));
            return Err(DiffError::BandRejected);
        }
        self.visited += groups.len();
        self.published += published;
        self.groups = groups;
        self.geometry = geometry;
        Ok(())
    }
    fn update(&mut self, views: [&mut EditorView; 2]) -> Result<(), DiffError> {
        self.dirty.clear();
        for (side, v) in views.iter().enumerate() {
            let g = &self.geometry[side];
            self.dirty.extend(
                v.intrinsic_changes_since(g.generation)
                    .unwrap()
                    .map(|line| g.rows[line])
                    .filter(|&i| i != usize::MAX),
            );
        }
        self.dirty.sort_unstable();
        self.dirty.dedup();
        let mut solved = Vec::with_capacity(self.dirty.len());
        let mut changes = Vec::new();
        for &i in &self.dirty {
            let mut group = self.groups[i];
            for (side, v) in views.iter().enumerate() {
                if let Some(line) = group.lines[side] {
                    group.height[side] = Intrinsic::from(&v.row_height_breakdown(line).unwrap());
                }
            }
            group.solve(i, self.ns, |side, id, band| {
                changes.push((side, id, band, views[side].block_band(id)))
            });
            solved.push(group);
        }
        let owner = self.owner();
        if changes
            .iter()
            .any(|(_, _, _, old)| old.is_some_and(|b| b.owner() != owner))
        {
            return Err(DiffError::BandRejected);
        }
        let apply = |v: &mut EditorView, id, band| match band {
            Some(b) => v.upsert_block_band(b),
            None => v.block_band(id).is_none() || v.remove_owner_block_band(owner, id),
        };
        for (n, &(side, id, band, _)) in changes.iter().enumerate() {
            if !apply(views[side], id, band) {
                for &(side, id, _, old) in changes[..n].iter().rev() {
                    assert!(apply(views[side], id, old));
                }
                return Err(DiffError::BandRejected);
            }
        }
        self.visited += solved.len();
        self.published += changes.len();
        for (&i, group) in self.dirty.iter().zip(solved) {
            self.groups[i] = group;
        }
        for (g, v) in self.geometry.iter_mut().zip(views) {
            g.generation = v.intrinsic_geometry_gen();
        }
        Ok(())
    }
    /// Retire every extension and reservation installed on both views.
    pub fn detach(&mut self, left: &mut EditorView, right: &mut EditorView) -> bool {
        if self.handles.is_none() || !self.bindings[0].owns(left) || !self.bindings[1].owns(right) {
            return false;
        }
        let [a, b] = self.handles.take().unwrap();
        a.detach(left, self.ns);
        b.detach(right, self.ns);
        true
    }
}
