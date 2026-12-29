//! Sparse source ownership and projected stacks. Only edits and fold changes
//! reproject anchors. Frame queries range over the visible projected stacks.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const SPACER_OWNER: BlockOwnerId = BlockOwnerId::new(u64::MAX);

#[derive(Default)]
pub(super) struct BandIndex {
    pub widths: BTreeMap<BlockOwnerId, f32>,
    generation: u64,
    dirty: std::collections::VecDeque<usize>,
    pub migrated_bands: usize,
    pub reprojected_rows: usize,
    by_id: BTreeMap<BlockId, AnchoredBand>,
    owners: BTreeMap<BlockOwnerId, BTreeSet<BlockId>>,
    sources: BTreeMap<usize, LineGroup>,
    rows: BTreeMap<usize, Stack>,
    // A fold or line join can project all reservations onto one row. Keep a
    // conservative integer bound so removal of a huge band loses no low bits.
    reserved_pixels: u128,
    alignment_pixels: f64,
}
#[derive(Default)]
struct LineGroup {
    line: Rc<std::cell::Cell<usize>>,
    ids: BTreeSet<BlockId>,
}
#[derive(Clone)]
struct AnchoredBand {
    band: BlockBand,
    line: Rc<std::cell::Cell<usize>>,
}
impl AnchoredBand {
    fn resolve(&self) -> BlockBand {
        let mut b = self.band;
        if let BlockPlacement::BeforeLine(l) | BlockPlacement::AfterLine(l) = &mut b.placement {
            *l = self.line.get();
        }
        b
    }
}

pub(super) struct MappedLine {
    pub line: usize,
    survives: bool,
    intact: bool,
}
/// Map sorted source lines with one pass over the change runs. An entirely
/// deleted line loses its reservations, but still has a reading fallback.
pub(super) fn line_mapper<'a>(
    old: &'a Rope,
    new: &'a Rope,
    changes: &'a ChangeDesc,
    endings: bool,
) -> impl FnMut(usize) -> MappedLine + 'a {
    let mut cursor = changes.iter_changed_ranges().peekable();
    let mut shift = 0isize;
    let mut last_end = None;
    move |line| {
        if line == usize::MAX || endings {
            return MappedLine {
                line,
                survives: true,
                intact: false,
            };
        }
        let at = old.line_start_byte(line).unwrap();
        let end = old.line_start_byte(line + 1).unwrap_or(old.len_bytes());
        while let Some(r) = cursor.next_if(|r| r.old_to <= at) {
            last_end = Some(r.old_to);
            shift = r.new_to as isize - r.old_to as isize;
        }
        match cursor.peek() {
            Some(r) if r.old_from <= at => MappedLine {
                line: new.byte_to_line(r.new_from),
                survives: !(at < end && end <= r.old_to && r.new_from == r.new_to),
                intact: false,
            },
            _ => MappedLine {
                line: new.byte_to_line(at.saturating_add_signed(shift)),
                survives: true,
                intact: last_end != Some(at),
            },
        }
    }
}
type Order = (u8, i32, u64, BlockId);
impl crate::prefix_tree::Key for Order {
    fn shifted(self, by: isize) -> Self {
        debug_assert_eq!(by, 0);
        self
    }
}
impl crate::prefix_tree::Weight<4> for AnchoredBand {
    fn weight(&self) -> [f64; 4] {
        let mut out = [0.; 4];
        let i = usize::from(phase(&self.band) >= 3) * 2
            + usize::from(self.band.kind == BlockBandKind::AlignmentPadding);
        out[i] = self.band.height;
        out
    }
}
fn key(b: BlockBand) -> Order {
    (phase(&b), b.order, b.secondary_order, b.id)
}
fn source(b: BlockBand) -> usize {
    match b.placement {
        BlockPlacement::BeforeLine(l) | BlockPlacement::AfterLine(l) => l,
        BlockPlacement::DocumentStart => 0,
        BlockPlacement::DocumentEnd => usize::MAX,
    }
}
#[derive(Default)]
struct Stack {
    bands: crate::prefix_tree::Tree<Order, AnchoredBand, 4>,
    height: RowHeightBreakdown,
}
fn bottom(k: Order, s: [f64; 4], natural: f64) -> f64 {
    s[0] + s[1] + if k.0 >= 3 { natural + s[2] + s[3] } else { 0. }
}
fn phase(b: &BlockBand) -> u8 {
    match b.placement {
        // Missing prefix groups precede the first real row and its intrinsic bands.
        BlockPlacement::DocumentStart if b.kind == BlockBandKind::AlignmentPadding => 0,
        BlockPlacement::DocumentStart => 1,
        BlockPlacement::BeforeLine(_) => 2,
        BlockPlacement::AfterLine(_) => 3,
        BlockPlacement::DocumentEnd => 4,
    }
}
impl Stack {
    fn refresh(&mut self) {
        let h = &mut self.height;
        [
            h.content_bands_before,
            h.alignment_padding_before,
            h.content_bands_after,
            h.alignment_padding_after,
        ] = self.bands.total;
    }
    fn visible(
        &self,
        from: f64,
        to: f64,
        mut emit: impl FnMut(BlockBand, f64, f64) -> bool,
    ) -> usize {
        let h = self.height.natural_content;
        self.bands
            .scan(
                |k, s| bottom(k, s, h) <= from,
                |k, b, s| {
                    let start = bottom(k, s, h);
                    start < to && emit(b.resolve(), start, start + b.band.height)
                },
            )
            .1
    }
    fn offset(&self, b: BlockBand) -> f64 {
        let k = key(b);
        bottom(
            k,
            self.bands.visit(|i, _| i < k, |_, _, _| false),
            self.height.natural_content,
        )
    }
}
fn last_header(folds: &FoldTree, count: usize) -> usize {
    folds.visible_line_to_doc(folds.doc_line_to_visible(count - 1))
}
fn project(b: BlockBand, folds: &FoldTree, count: usize) -> Option<usize> {
    let line = match b.placement {
        BlockPlacement::DocumentStart => return Some(0),
        BlockPlacement::DocumentEnd => count - 1,
        BlockPlacement::BeforeLine(l) | BlockPlacement::AfterLine(l) => {
            if b.hide_when_folded && folds.is_line_hidden(l) {
                return None;
            }
            l
        }
    };
    Some(folds.visible_line_to_doc(folds.doc_line_to_visible(line)))
}
impl BandIndex {
    fn invalidate(&mut self) {
        self.generation += 1;
        self.dirty.clear();
    }
    pub(super) fn changed(&mut self, line: usize) {
        self.generation += 1;
        const JOURNAL: usize = 1024;
        if self.dirty.capacity() == 0 {
            self.dirty.reserve_exact(JOURNAL);
        }
        if self.dirty.len() == JOURNAL {
            self.dirty.pop_front();
        }
        self.dirty.push_back(line);
    }
    pub(super) fn leading(&self, line: usize) -> f64 {
        self.rows.get(&line).map_or(0., |s| s.height.leading())
    }
    pub(super) fn measure(
        &mut self,
        line: usize,
        natural_content: f32,
        measured: bool,
    ) -> RowHeightBreakdown {
        let mut h = RowHeightBreakdown {
            line,
            natural_content: natural_content.into(),
            measured,
            ..Default::default()
        };
        if let Some(s) = self.rows.get_mut(&line) {
            s.height.natural_content = natural_content.into();
            s.height.measured = measured;
            h = s.height;
        }
        h
    }
    pub(super) fn reset_metrics(&mut self, v: &mut VirtualLineViewport) {
        self.invalidate();
        v.extents_mut().clear_overrides();
        for (&line, stack) in &mut self.rows {
            let row = v.folds().doc_line_to_visible(line);
            stack.height.natural_content = v.extents().default_line_height().into();
            stack.height.measured = false;
            v.extents_mut()
                .set_exact(row, stack.height.total(), stack.height.measured);
        }
    }
    fn project_one(&mut self, v: &mut VirtualLineViewport, count: usize, b: BlockBand, add: bool) {
        let Some(line) = project(b, v.folds(), count) else {
            return;
        };
        let row = v.folds().doc_line_to_visible(line);
        if b.kind == BlockBandKind::AlignmentPadding {
            self.alignment_pixels += if add { b.height } else { -b.height };
        }
        let stack = self.rows.entry(line).or_insert_with(|| {
            let natural_content = v.extents().exact(row);
            Stack {
                height: RowHeightBreakdown {
                    line,
                    natural_content,
                    measured: v.extents().measured(row),
                    ..Default::default()
                },
                ..Default::default()
            }
        });
        // Empty reservations keep their identity without entering the pixel index.
        stack.bands.set(
            key(b),
            (add && b.height > 0.).then(|| self.by_id[&b.id].clone()),
        );
        stack.refresh();
        v.extents_mut()
            .set_exact(row, stack.height.total(), stack.height.measured);
        if stack.bands.is_empty() {
            self.rows.remove(&line);
        }
    }
    fn remove_source(&mut self, b: BlockBand) {
        self.reserved_pixels -= b.height.ceil() as u128;
        self.by_id.remove(&b.id);
        let ids = &mut self.sources.get_mut(&source(b)).unwrap().ids;
        ids.remove(&b.id);
        if ids.is_empty() {
            self.sources.remove(&source(b));
        }
        let ids = self.owners.get_mut(&b.owner).unwrap();
        ids.remove(&b.id);
        if ids.is_empty() {
            self.owners.remove(&b.owner);
        }
    }
    fn insert_source(&mut self, b: BlockBand) {
        self.reserved_pixels += b.height.ceil() as u128;
        let group = self.sources.entry(source(b)).or_default();
        group.line.set(source(b));
        group.ids.insert(b.id);
        self.by_id.insert(
            b.id,
            AnchoredBand {
                band: b,
                line: group.line.clone(),
            },
        );
        self.owners.entry(b.owner).or_default().insert(b.id);
    }
    fn affected(&self, ranges: Vec<Range<usize>>) -> Vec<usize> {
        let mut lines = Vec::new();
        let mut end = 0;
        for range in ranges {
            if range.end > end {
                lines.extend(
                    self.sources
                        .range(range.start.max(end)..range.end)
                        .map(|(&l, _)| l),
                );
                end = range.end;
            }
        }
        lines
    }
    fn fold_ranges(old: &FoldTree, new: &FoldTree) -> Vec<Range<usize>> {
        let keys = |f: &FoldTree| {
            f.ranges()
                .map(|r| (r.start_line, r.end_line))
                .collect::<BTreeSet<_>>()
        };
        keys(old)
            .symmetric_difference(&keys(new))
            .map(|&(a, b)| a + 1..b + 1)
            .collect()
    }
    pub(super) fn remap(
        &mut self,
        v: &mut VirtualLineViewport,
        old: &Rope,
        new: &Rope,
        changes: &ChangeDesc,
        revision: u64,
        endings: bool,
    ) {
        self.invalidate();
        let mut ranges = Vec::new();
        let mut start = 0;
        for (a, b) in changes
            .line_runs(old, new, false)
            .unwrap_or_else(|| vec![(0..old.line_count(), 0..new.line_count())])
        {
            ranges.push(if a.start == b.start {
                a.clone()
            } else {
                start..a.end
            });
            start = a.end;
        }
        if old.line_count() != new.line_count() {
            ranges.push(start..old.line_count());
        }
        let mut folds = v.folds().clone();
        folds.apply_change_desc(old, new, changes);
        // Both inputs are ordered. Merge them once, without sorting the edits.
        let mut edits = ranges.into_iter().peekable();
        let mut ranges = Vec::new();
        for fold in Self::fold_ranges(v.folds(), &folds) {
            while let Some(edit) = edits.next_if(|r| r.start <= fold.start) {
                ranges.push(edit);
            }
            ranges.push(fold);
        }
        ranges.extend(edits);
        // A header can have no source of its own, only projected reservations.
        let mut refresh = ranges
            .iter()
            .flat_map(|r| self.rows.range(r.clone()).map(|(&l, _)| l))
            .collect::<Vec<_>>();
        let mut lines = self.affected(ranges);
        if self.sources.contains_key(&usize::MAX)
            && (old.line_count() != new.line_count()
                || last_header(v.folds(), old.line_count())
                    != last_header(&folds, new.line_count()))
        {
            lines.push(usize::MAX)
        }
        let mut map = line_mapper(old, new, changes, endings);
        // Decide before removing any keys. A join can land on a stationary
        // source, including one outside the affected ranges.
        let mut targets = BTreeMap::new();
        let mapped_lines = lines
            .iter()
            .map(|&line| {
                let mapped = map(line);
                if mapped.survives {
                    *targets.entry(mapped.line).or_insert(0usize) += 1;
                }
                mapped
            })
            .collect::<Vec<_>>();
        let mut moved = Vec::new();
        let mut shifted = Vec::new();
        let mut shifted_end = false;
        for (&line, mapped) in lines.iter().zip(mapped_lines) {
            if line == usize::MAX && shifted_end {
                continue;
            }
            let target = mapped.survives.then_some(mapped.line);
            // A character edit on a dense row invalidates its text measurement,
            // not its reservations. Keep that stack and its source index intact.
            if target == Some(line)
                && line != usize::MAX
                && v.folds().is_line_hidden(line) == folds.is_line_hidden(line)
                && v.folds()
                    .visible_line_to_doc(v.folds().doc_line_to_visible(line))
                    == folds.visible_line_to_doc(folds.doc_line_to_visible(line))
            {
                continue;
            }
            // Move an intact, independently projected line as one unit. Delay
            // insertion until every old key has been evacuated (including joins).
            let old_end = last_header(v.folds(), old.line_count());
            let new_end = last_header(&folds, new.line_count());
            let has_doc_end = self.sources.contains_key(&usize::MAX);
            if let Some(to) = target
                && line != usize::MAX
                && line != 0
                && to != 0
                && line != to
                && !v.folds().is_line_hidden(line)
                && !folds.is_line_hidden(to)
                && !v.folds().is_line_hidden(to)
                && !v.folds().is_line_hidden(line + 1)
                && !folds.is_line_hidden(to + 1)
                && !v.folds().is_line_hidden(to + 1)
                && mapped.intact
                && targets[&to] == 1
                && ((!self.sources.contains_key(&to) && !self.rows.contains_key(&to))
                    || lines.binary_search(&to).is_ok())
                && (!has_doc_end
                    || (line + 1 == old.line_count() && to + 1 == new.line_count())
                    || (line + 1 != old.line_count() && to != old_end && to != new_end))
            {
                shifted_end = line + 1 == old.line_count() && to + 1 == new.line_count();
                let group = self.sources.remove(&line).unwrap();
                let stack = self.rows.remove(&line);
                shifted.push((to, group, stack));
                continue;
            }
            self.reprojected_rows += 1;
            let ids = self.sources[&line].ids.iter().copied().collect::<Vec<_>>();
            for id in ids {
                self.migrated_bands += 1;
                let mut b = self.by_id[&id].resolve();
                self.project_one(v, old.line_count(), b, false);
                self.remove_source(b);
                match &mut b.placement {
                    BlockPlacement::BeforeLine(l) | BlockPlacement::AfterLine(l) => {
                        if let Some(t) = target {
                            *l = t
                        } else {
                            continue;
                        }
                    }
                    _ => {}
                }
                moved.push(b);
            }
        }
        v.apply_change_desc(old, new, changes, revision);
        for (line, group, stack) in shifted {
            group.line.set(line);
            assert!(self.sources.insert(line, group).is_none());
            if let Some(mut stack) = stack {
                // A later hunk may have invalidated the shifted text extent.
                refresh.push(line);
                stack.height.line = line;
                assert!(self.rows.insert(line, stack).is_none());
                self.reprojected_rows += 1;
            }
        }
        for line in refresh {
            let row = v.folds().doc_line_to_visible(line);
            if let Some(stack) = self.rows.get_mut(&line)
                && v.extents().exact(row) != stack.height.total()
            {
                self.reprojected_rows += 1;
                stack.height.natural_content = v.extents().exact(row);
                stack.height.measured = v.extents().measured(row);
                v.extents_mut()
                    .set_exact(row, stack.height.total(), stack.height.measured);
            }
        }
        for b in moved {
            self.insert_source(b);
            self.project_one(v, new.line_count(), b, true);
        }
    }
    pub(super) fn window_heights(
        &self,
        v: &VirtualLineViewport,
        out: &mut Vec<RowHeightBreakdown>,
    ) {
        let Some(start) = v.slots().next() else {
            return;
        };
        let mut rows = self.rows.range(start.line_index()..).peekable();
        for slot in v.slots() {
            let line = slot.line_index();
            out.push(rows.next_if(|&(&l, _)| l == line).map_or(
                RowHeightBreakdown {
                    line,
                    ..Default::default()
                },
                |(_, s)| s.height,
            ));
        }
    }
    pub(super) fn freeze(&self, v: &VirtualLineViewport, f: &mut PreparedViewportSnapshot) {
        f.bands.clear();
        let visible = v.visible_lines();
        if visible.is_empty() {
            return;
        }
        let start = v.folds().visible_line_to_doc(visible.start);
        let end = v.folds().visible_line_to_doc(visible.end - 1);
        let code = f.regions.code_rect;
        for (&line, stack) in self.rows.range(start..=end) {
            let row = v.folds().doc_line_to_visible(line);
            let origin = v.window_slot(row).y_offset();
            let top = origin - f.scroll.1;
            f.telemetry.visited_bands +=
                stack.visible(-top, f64::from(code.height) - top, |band, start, end| {
                    let code_top = f64::from(code.y);
                    let y = top + start + code_top;
                    let bottom = top + end + code_top;
                    let clipped = y.max(code_top);
                    let limit = bottom.min(code_top + f64::from(code.height));
                    if limit > clipped {
                        let rect =
                            Rect::new(code.x, y as f32, code.width, bottom as f32 - y as f32);
                        let clipped_rect =
                            Rect::new(code.x, clipped as f32, code.width, (limit - clipped) as f32);
                        f.bands.push(PreparedBand {
                            top: y,
                            band,
                            rect,
                            clipped_rect,
                        });
                    }
                    true
                });
        }
    }
}
struct BandDelta {
    old: Vec<BlockId>,
    add: Vec<BlockBand>,
    totals: BTreeMap<usize, (f64, bool)>,
}

#[derive(Clone, Copy)]
pub(super) enum ReadingAnchor {
    Top,
    TextLine {
        line: usize,
        screen_offset: f64,
    },
    Band {
        id: BlockId,
        inner_offset: f64,
        fallback_line: usize,
    },
}
impl EditorView {
    /// Monotonic cursor for natural height, intrinsic reservations and projection changes.
    pub fn intrinsic_geometry_gen(&self) -> u64 {
        self.work.bands.generation
    }
    /// Changed visible source indices, including offscreen rows. Repeated indices are
    /// possible. `None` requires a full refresh after a global change or journal rollover.
    pub fn intrinsic_changes_since(
        &self,
        generation: u64,
    ) -> Option<impl Iterator<Item = usize> + '_> {
        let index = &self.work.bands;
        let n = usize::try_from(index.generation.checked_sub(generation)?).ok()?;
        Some(
            index
                .dirty
                .range(index.dirty.len().checked_sub(n)?..)
                .copied(),
        )
    }
    /// Exact current geometry, including estimates for unmeasured lines. Hidden
    /// or out-of-range source lines have no projected row.
    pub fn row_height_breakdown(&self, line: usize) -> Option<RowHeightBreakdown> {
        let v = &self.viewport;
        if line >= self.rope.line_count() || v.folds().is_line_hidden(line) {
            return None;
        }
        Some(self.work.bands.rows.get(&line).map_or_else(
            || {
                let row = v.folds().doc_line_to_visible(line);
                RowHeightBreakdown {
                    line,
                    natural_content: v.extents().exact(row),
                    measured: v.extents().measured(row),
                    ..Default::default()
                }
            },
            |s| s.height,
        ))
    }
    /// Combined visible row heights excluding alignment reservations from all owners.
    pub fn intrinsic_document_height(&self) -> f64 {
        let count = self
            .viewport
            .folds()
            .visible_line_count(self.rope.line_count());
        self.viewport.extents().total_height(count) - self.work.bands.alignment_pixels
    }
    /// Current horizontal reservation of one virtual layer.
    pub fn owner_min_content_width(&self, owner: BlockOwnerId) -> f32 {
        self.work
            .bands
            .widths
            .get(&owner)
            .copied()
            .unwrap_or_default()
    }
    /// Reserve horizontal content for a virtual layer until its bands are cleared.
    /// Zero releases the reservation. Wrapped views suppress horizontal scrolling.
    pub fn set_owner_min_content_width(&mut self, owner: BlockOwnerId, width: f32) -> bool {
        if !width.is_finite() || width < 0. {
            return false;
        }
        let widths = &mut self.work.bands.widths;
        if widths.get(&owner).copied().unwrap_or_default() == width {
            return true;
        }
        if width == 0. {
            widths.remove(&owner);
        } else {
            widths.insert(owner, width);
        }
        self.needs_layout = true;
        self.clamp_scroll_to_extents();
        true
    }
    /// Bands of one owner, in stable ID order. The maximum owner ID is reserved for spacers.
    pub fn block_bands(&self, owner: BlockOwnerId) -> impl Iterator<Item = BlockBand> + '_ {
        self.work
            .bands
            .owners
            .get(&owner)
            .into_iter()
            .flatten()
            .map(|id| self.work.bands.by_id[id].resolve())
    }
    pub(super) fn admits_band(&self, band: BlockBand) -> bool {
        let index = &self.work.bands;
        let old = self.block_band(band.id);
        band.owner != SPACER_OWNER
            && band.id.is_spacer() == (band.owner == SPACER_OWNER)
            && band.height.is_finite()
            && band.height >= 0.
            && !matches!(band.placement, BlockPlacement::BeforeLine(line) | BlockPlacement::AfterLine(line) if line >= self.rope.line_count())
            && old.is_none_or(|b| b.owner == band.owner)
            && (index.reserved_pixels - old.map_or(0, |b| b.height.ceil() as u128))
                .saturating_add(band.height.ceil() as u128)
                <= f32::MAX as u128
    }
    /// Insert or update one band. Reject out-of-range anchors and cross-owner ID collisions.
    /// Total reserved pixels must fit one row even after a fold or line join.
    pub fn upsert_block_band(&mut self, band: BlockBand) -> bool {
        self.admits_band(band) && self.modify_bands(band.owner, &[], &[band])
    }
    pub(super) fn resize_compensated(&mut self, band: BlockBand, delta: f64) -> bool {
        let Some(old) = self.block_band(band.id) else {
            return false;
        };
        // Repeated sizing passes may report the same reservation. Apply the
        // prefix shift exactly once, relative to the pre-resize scroll point.
        if old == band {
            return true;
        }
        let y = self.scroll_y;
        let inside = self
            .block_band_at_offset(y)
            .is_some_and(|(b, _)| b.id == band.id);
        if !self.upsert_block_band(band) {
            return false;
        }
        if inside {
            self.compensate_to((y + delta).clamp(0., self.current_scroll_limits().1));
        }
        true
    }
    /// Resolve a reservation by ID, including bands outside the viewport.
    pub fn block_band(&self, id: BlockId) -> Option<BlockBand> {
        self.work.bands.by_id.get(&id).map(AnchoredBand::resolve)
    }
    /// Reservation containing a document-space y coordinate and its exact top.
    pub fn block_band_at_offset(&self, y: f64) -> Option<(BlockBand, f64)> {
        let vp = &self.viewport;
        let count = vp.folds().visible_line_count(self.rope.line_count());
        let row = vp.extents().line_at_offset(y, count);
        let stack = self
            .work
            .bands
            .rows
            .get(&vp.folds().visible_line_to_doc(row))?;
        let top = vp.extents().line_offset(row);
        let within = y - top;
        let mut found = None;
        stack.visible(within, within.next_up(), |b, start, end| {
            if start <= within && within < end {
                found = Some((b, top + start));
            }
            false
        });
        found
    }
    /// Document-space offset of a projected reservation, including offscreen gaps.
    pub fn block_band_top(&self, id: BlockId) -> Option<f64> {
        let b = self.block_band(id)?;
        let folds = self.viewport.folds();
        let line = project(b, folds, self.rope.line_count())?;
        let stack = self.work.bands.rows.get(&line)?;
        Some(
            self.viewport
                .extents()
                .line_offset(folds.doc_line_to_visible(line))
                + stack.offset(b),
        )
    }
    pub(super) fn can_remove_band(&self, owner: BlockOwnerId, id: BlockId) -> bool {
        owner != SPACER_OWNER && self.block_band(id).is_some_and(|b| b.owner == owner)
    }
    /// Retire a reservation only if it still belongs to this non-spacer owner.
    pub fn remove_owner_block_band(&mut self, owner: BlockOwnerId, id: BlockId) -> bool {
        self.can_remove_band(owner, id) && self.modify_bands(owner, &[id], &[])
    }
    /// Retire one non-spacer band by ID.
    pub fn remove_block_band(&mut self, id: BlockId) -> bool {
        let Some(b) = self.work.bands.by_id.get(&id) else {
            return false;
        };
        self.modify_owner_bands(b.band.owner, &[id], &[])
    }
    /// Atomically remove and upsert bands for one owner in a single transaction,
    /// checking combined pixel and per-row budgets before mutating any state.
    pub fn modify_owner_bands(
        &mut self,
        owner: BlockOwnerId,
        remove: &[BlockId],
        upsert: &[BlockBand],
    ) -> bool {
        owner != SPACER_OWNER && self.modify_bands(owner, remove, upsert)
    }
    /// Atomically replace one owner's bands, preserving unchanged measurements.
    pub fn replace_owner_bands(&mut self, owner: BlockOwnerId, bands: Vec<BlockBand>) -> bool {
        let old: Vec<BlockId> = self.block_bands(owner).map(|b| b.id).collect();
        owner != SPACER_OWNER && self.modify_bands(owner, &old, &bands)
    }
    /// Remove this owner's reservations only.
    pub fn clear_owner_bands(&mut self, owner: BlockOwnerId) {
        self.replace_owner_bands(owner, Vec::new());
        self.set_owner_min_content_width(owner, 0.);
    }
    /// Replace before-line spacers. Each source line accepts one spacer.
    pub fn set_block_spacers(&mut self, spacers: Vec<BlockSpacer>) -> bool {
        let bands: Vec<BlockBand> = spacers
            .into_iter()
            .map(|s| {
                BlockBand::new(
                    BlockId::for_spacer(s.line()),
                    SPACER_OWNER,
                    BlockPlacement::BeforeLine(s.line()),
                    s.height(),
                )
                .unwrap()
            })
            .collect();
        let old: Vec<BlockId> = self.block_bands(SPACER_OWNER).map(|b| b.id).collect();
        self.modify_bands(SPACER_OWNER, &old, &bands)
    }
    fn prepare_band_delta(
        &self,
        owner: BlockOwnerId,
        remove: &[BlockId],
        bands: &[BlockBand],
    ) -> Option<BandDelta> {
        let count = self.rope.line_count();
        let index = &self.work.bands;
        let mut ids = BTreeSet::new();
        for b in bands {
            if b.owner != owner
                || b.id.is_spacer() != (b.owner == SPACER_OWNER)
                || !b.height.is_finite()
                || b.height < 0.
                || !ids.insert(b.id)
                || index
                    .by_id
                    .get(&b.id)
                    .is_some_and(|prev| prev.band.owner != owner)
                || matches!(b.placement,BlockPlacement::BeforeLine(l)|BlockPlacement::AfterLine(l) if l>=count)
            {
                return None;
            }
        }
        let mut seen_remove = BTreeSet::new();
        let mut old: Vec<BlockId> = remove
            .iter()
            .copied()
            .filter(|id| {
                !ids.contains(id)
                    && seen_remove.insert(*id)
                    && index
                        .by_id
                        .get(id)
                        .is_some_and(|prev| prev.band.owner == owner)
            })
            .collect();
        let mut add = Vec::new();
        for &b in bands {
            if let Some(prev) = index.by_id.get(&b.id) {
                if prev.resolve() == b {
                    continue;
                }
                old.push(b.id);
            }
            add.push(b);
        }
        if old.is_empty() && add.is_empty() {
            return Some(BandDelta {
                old,
                add,
                totals: BTreeMap::new(),
            });
        }
        let mut budget = index.reserved_pixels;
        for id in &old {
            budget -= index.by_id[id].band.height.ceil() as u128;
        }
        for b in &add {
            budget = budget.saturating_add(b.height.ceil() as u128);
        }
        if budget > f32::MAX as u128 {
            return None;
        }
        let mut totals = BTreeMap::new();
        for (b, sign) in old
            .iter()
            .map(|id| (index.by_id[id].resolve(), -1.))
            .chain(add.iter().map(|&b| (b, 1.)))
        {
            if let Some(line) = project(b, self.viewport.folds(), count) {
                let row = self.viewport.folds().doc_line_to_visible(line);
                let (total, intrinsic) = totals
                    .entry(line)
                    .or_insert_with(|| (self.viewport.extents().exact(row), false));
                *intrinsic |= b.kind == BlockBandKind::Content;
                *total += sign * b.height;
            }
        }
        if totals
            .values()
            .any(|(h, _)| !h.is_finite() || *h > f64::from(f32::MAX))
        {
            return None;
        }
        Some(BandDelta { old, add, totals })
    }
    fn modify_bands(&mut self, owner: BlockOwnerId, old: &[BlockId], bands: &[BlockBand]) -> bool {
        let Some(BandDelta { old, add, totals }) = self.prepare_band_delta(owner, old, bands)
        else {
            return false;
        };
        if old.is_empty() && add.is_empty() {
            return true;
        }
        let count = self.rope.line_count();
        let anchor = self.reading_anchor();
        let index = &mut self.work.bands;
        for (line, (_, intrinsic)) in totals {
            if intrinsic {
                index.changed(line);
            }
        }
        for id in old {
            let b = index.by_id[&id].resolve();
            index.project_one(&mut self.viewport, count, b, false);
            index.remove_source(b);
        }
        for b in add {
            index.insert_source(b);
            index.project_one(&mut self.viewport, count, b, true);
        }
        self.needs_layout = true;
        self.restore_anchor(anchor, |l| l);
        true
    }
    pub(super) fn compensate(&mut self, delta: f64) {
        self.compensate_to((self.scroll_y + delta).max(0.));
    }
    pub(super) fn compensate_to(&mut self, next: f64) {
        self.work.compensation += next - self.scroll_y;
        self.scroll_y = next;
    }
    pub(super) fn anchor_origin(&self, line: usize) -> f64 {
        let row = self.viewport.folds().doc_line_to_visible(line);
        let header = self.viewport.folds().visible_line_to_doc(row);
        self.viewport.extents().line_offset(row) + self.work.bands.leading(header)
    }
    pub(super) fn reading_anchor(&self) -> ReadingAnchor {
        if self.scroll_y <= 0. {
            return ReadingAnchor::Top;
        }
        let v = &self.viewport;
        let count = v.folds().visible_line_count(self.rope.line_count());
        let row = v.extents().line_at_offset(self.scroll_y, count);
        let mut line = v.folds().visible_line_to_doc(row);
        let top = v.extents().line_offset(row);
        let within = self.scroll_y - top;
        let height = f64::from(self.frame.regions.code_rect.height);
        if let Some(stack) = self.work.bands.rows.get(&line) {
            let mut anchor = None;
            stack.visible(within, within + height, |b, start, end| {
                if start <= within && end >= within + height {
                    anchor = Some(ReadingAnchor::Band {
                        id: b.id,
                        inner_offset: within - start,
                        fallback_line: line,
                    })
                }
                false
            });
            if let Some(anchor) = anchor {
                return anchor;
            }
            if within >= stack.height.leading() + stack.height.natural_content && row + 1 < count {
                let next = v.folds().visible_line_to_doc(row + 1);
                if self.anchor_origin(next) < self.scroll_y + height {
                    line = next;
                }
            }
        }
        ReadingAnchor::TextLine {
            line,
            screen_offset: self.anchor_origin(line) - self.scroll_y,
        }
    }
    pub(super) fn restore_anchor(
        &mut self,
        anchor: ReadingAnchor,
        map: impl FnOnce(usize) -> usize,
    ) {
        let y = match anchor {
            ReadingAnchor::Top => return,
            ReadingAnchor::TextLine {
                line,
                screen_offset,
            } => self.anchor_origin(map(line)) - screen_offset,
            ReadingAnchor::Band {
                id,
                inner_offset,
                fallback_line,
            } => {
                let v = &self.viewport;
                let index = &self.work.bands;
                if let Some(b) = index.by_id.get(&id).map(AnchoredBand::resolve)
                    && b.height > 0.
                    && let Some(line) = project(b, v.folds(), self.rope.line_count())
                {
                    v.extents().line_offset(v.folds().doc_line_to_visible(line))
                        + index.rows[&line].offset(b)
                        + inner_offset.min(b.height)
                } else {
                    self.anchor_origin(map(fallback_line))
                }
            }
        };
        self.compensate_to(y.max(0.));
    }
    pub(super) fn change_folds(&mut self, edit: impl FnOnce(&mut FoldTree)) {
        let anchor = self.reading_anchor();
        let v = &mut self.viewport;
        let mut next = v.folds().clone();
        edit(&mut next);
        let index = &mut self.work.bands;
        let count = self.rope.line_count();
        let ranges = BandIndex::fold_ranges(v.folds(), &next);
        if !ranges.is_empty() {
            index.invalidate();
        }
        let mut lines = index.affected(ranges);
        if index.sources.contains_key(&usize::MAX)
            && last_header(v.folds(), count) != last_header(&next, count)
        {
            lines.push(usize::MAX)
        }
        let bands = lines
            .into_iter()
            .flat_map(|l| {
                index.sources[&l]
                    .ids
                    .iter()
                    .map(|id| index.by_id[id].resolve())
            })
            .collect::<Vec<_>>();
        for &b in &bands {
            index.project_one(v, count, b, false);
        }
        v.update_folds_anchored(|f| *f = next);
        for b in bands {
            index.project_one(v, count, b, true);
        }
        self.restore_anchor(anchor, |l| l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacing_only_band_preserves_measurement_before_next_layout() {
        let mut view = EditorView::from_text("a");
        let make = |h| {
            BlockBand::new(
                BlockId::new(0),
                BlockOwnerId::new(1),
                BlockPlacement::BeforeLine(0),
                h,
            )
            .unwrap()
        };
        for natural in [60., view.viewport.extents().default_line_height()] {
            view.viewport.extents_mut().set_line_height(0, natural);
            assert!(view.upsert_block_band(make(10.)));
            assert!(view.work.bands.rows[&0].height.measured);
            let h = view.work.bands.measure(0, natural, true);
            view.viewport.extents_mut().set_exact(0, h.total(), true);
            assert!(view.upsert_block_band(make(15.)));
            let row = view.work.bands.rows[&0].height;
            assert!(row.measured && view.viewport.extents().measured(0));
            assert_eq!(row.natural_content(), natural);
            assert!(view.remove_block_band(BlockId::new(0)));
        }
    }

    #[test]
    fn modify_owner_bands_deduplicates_remove_ids_without_budget_underflow() {
        let mut view = EditorView::from_text("a\nb\n");
        let owner = view.fresh_band_owner();
        let id_a = BlockId::new(10);
        let id_b = BlockId::new(11);
        let band_a = BlockBand::new(id_a, owner, BlockPlacement::AfterLine(0), 24.).unwrap();
        let band_b = BlockBand::new(id_b, owner, BlockPlacement::AfterLine(1), 36.).unwrap();
        assert!(view.modify_owner_bands(owner, &[], &[band_a]));
        assert_eq!(view.work.bands.reserved_pixels, 24);
        // Passing `id_a` twice in `remove` must not double-subtract from `reserved_pixels`
        // or panic when removing the band.
        assert!(view.modify_owner_bands(owner, &[id_a, id_a], &[band_b]));
        assert_eq!(view.block_band(id_a), None);
        assert_eq!(view.block_band(id_b), Some(band_b));
        assert_eq!(view.work.bands.reserved_pixels, 36);
        assert!(view.modify_owner_bands(owner, &[id_b, id_b], &[]));
        assert_eq!(view.block_band(id_b), None);
        assert_eq!(view.work.bands.reserved_pixels, 0);
    }
}
