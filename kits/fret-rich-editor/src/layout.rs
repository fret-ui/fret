use super::*;
use fret_editor::LineExtentIndex;
use fret_render::FontScope;
pub(super) const CODE_HEADER: f32 = 26.;
pub(super) const CODE_PADDING: f32 = 6.;
/// Work performed by a single viewport preparation.
#[derive(Default, Debug, Clone, Copy)]
#[non_exhaustive]
pub struct FrameStats {
    /// Rows actually visited, including overscan.
    pub visited_rows: usize,
    /// Row lookups to transfer measured heights and assemble viewport items.
    pub row_queries: usize,
    /// Inline measurement buckets inspected by document changes.
    pub inline_bucket_visits: usize,
    /// Paragraph cache misses.
    pub shape_count: usize,
    /// Source bytes shaped for virtualized read-only previews.
    pub preview_bytes: usize,
    /// Reused shaped paragraphs.
    pub cache_hits: usize,
    /// Height lookups with unchanged inputs.
    pub height_hits: usize,
    /// Valid row measurements reused before shaping.
    pub height_memo_hits: usize,
    /// Resident shaped entries reused.
    pub shape_hits: usize,
    /// Newly shaped entries.
    pub shape_misses: usize,
    /// Structural splices and point writes since the last preparation.
    pub extent_updates: usize,
    /// Lexical lines entered across the live pool.
    pub syntax_lines: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Item {
    pub id: Id,
    pub row_id: Id,
    pub rect: Rect,
    pub row_rect: Rect,
    pub origin: [f32; 2],
    pub width: f32,
    pub header: bool,
    pub gap: Option<usize>,
    pub replaced_object: bool,
    pub splice: Option<([usize; 2], usize)>,
}
struct RowHeightMemo {
    doc: doc::DocumentId,
    width_q: u32,
    columns: u64,
    stamp: u64,
    cells: Vec<(Id, u64, u64)>,
    layout_gen: u64,
    mounted: bool,
    height: f32,
}
impl RowHeightMemo {
    fn columns_stamp(state: &DocState, id: Id, table: bool) -> u64 {
        if table
            && let Ok(ParentId::Block(parent)) = state.parent_of(id)
            && let Ok(node) = state.block_by_id(parent)
        {
            node.content_stamp()
        } else {
            0
        }
    }
    fn matches_row(
        &self,
        state: &DocState,
        id: Id,
        width_q: u32,
        layout_gen: u64,
        mounted: bool,
        shapes: &shaping::Shapes,
    ) -> bool {
        let Ok(node) = state.block_by_id(id) else {
            return false;
        };
        let table = *node.kind() == Kind::TableRow;
        if self.doc != state.doc_id()
            || self.width_q != width_q
            || self.stamp != node.content_stamp()
            || self.columns != Self::columns_stamp(state, id, table)
            || self.layout_gen != layout_gen
            || self.mounted != mounted
        {
            return false;
        }
        if table {
            if self.cells.len() != node.child_count() {
                return false;
            }
            self.cells
                .iter()
                .enumerate()
                .all(|(j, &(leaf, stamp, box_gen))| {
                    state.child(ParentId::Block(id), j) == Some(leaf)
                        && state
                            .block_by_id(leaf)
                            .is_ok_and(|cell| cell.content_stamp() == stamp)
                        && shapes.generation(leaf) == box_gen
                })
        } else {
            self.cells == [(id, node.content_stamp(), shapes.generation(id))]
        }
    }
}
pub(super) struct Flow {
    pub bounds: Rect,
    pub scope: FontScope,
    pub scroll: f64,
    extents: LineExtentIndex,
    memo: HashMap<Id, RowHeightMemo>,
    detached: HashMap<Id, Vec<Id>>,
    provisional: std::collections::HashSet<Id>,
    pub frame: u64,
    pub geometry_gen: u64,
    published_scroll: f64,
    published_leaves: Vec<(Id, Rect, u64)>,
    pub(super) published_selection: Option<[Point; 2]>,
    pub pending_caret_reveal: bool,
    pending_updates: usize,
    pending_queries: usize,
    pub prepared: Option<(u64, u64)>,
    pub layout_gen: u64,
    pub stats: FrameStats,
    pub items: Vec<Item>,
    pub hosts: HashMap<Id, HostBlockHeightReceipt>,
    pub rounds: usize,
    pub selection: Vec<Rect>,
    pub caret: Option<Rect>,
    anchor: Option<(Id, f64)>,
    dictionary: u64,
    direction: fret_core::text::TextDirection,
}
impl Flow {
    pub fn new(c: &RichEditorConfig) -> Self {
        Self {
            bounds: Rect::default(),
            scope: FontScope::new(0, 0),
            scroll: 0.,
            extents: LineExtentIndex::new(
                (c.body_size * c.text_scale * c.line_height + c.block_spacing).max(1.),
            ),
            memo: HashMap::new(),
            detached: Default::default(),
            provisional: Default::default(),
            frame: 0,
            geometry_gen: 0,
            published_scroll: 0.,
            published_leaves: Vec::new(),
            published_selection: None,
            pending_caret_reveal: false,
            pending_updates: 0,
            pending_queries: 0,
            prepared: None,
            layout_gen: 1,
            stats: FrameStats::default(),
            items: vec![],
            hosts: HashMap::new(),
            rounds: 0,
            selection: vec![],
            caret: None,
            anchor: None,
            dictionary: 0,
            direction: c.direction,
        }
    }
    pub(super) fn row_offset(&self, index: usize) -> f64 {
        self.extents.line_offset(index)
    }
    pub(super) fn reset_metrics(&mut self, state: &DocState) {
        self.anchor = self.anchor.or_else(|| self.capture(state));
        self.layout_gen += 1;
        self.extents.clear_overrides();
        self.memo.clear();
        self.detached.clear();
        self.provisional.clear();
        self.hosts.clear();
        self.restore(state, self.anchor);
    }
    fn capture(&self, s: &DocState) -> Option<(Id, f64)> {
        let i = self
            .extents
            .line_at_offset(self.scroll, s.visible_row_count() as usize);
        Some((
            s.row_at_visible_index(i as u64)?,
            self.scroll - self.extents.line_offset(i),
        ))
    }
    fn restore(&mut self, s: &DocState, anchor: Option<(Id, f64)>) {
        if let Some((i, dy)) = anchor.and_then(|(id, dy)| Some((row(s, id)?, dy))) {
            self.scroll = self.extents.line_offset(i) + dy
        }
    }
    pub fn clear_provisional(
        &mut self,
        state: &DocState,
        config: &RichEditorConfig,
        shapes: &shaping::Shapes,
        pool: &code_pool::Pool,
    ) {
        if self.provisional.is_empty() {
            return;
        }
        let anchor = self.anchor.or_else(|| self.capture(state));
        self.anchor = anchor.filter(|(id, _)| row(state, *id).is_some());
        for id in self.provisional.drain() {
            let Some(index) = row(state, id) else {
                continue;
            };
            let width_q = effective_width(state, id, self.bounds, config.indent).to_bits();
            let mounted = pool.slots.iter().any(|slot| slot.id == id);
            if let Some(t) = self.hosts.get(&id).filter(|t| {
                state.block_by_id(id).is_ok_and(|n| {
                    matches!(n.kind(), Kind::CustomHostBlock { .. })
                        && t.doc_id == state.doc_id()
                        && t.block_content_stamp == n.content_stamp()
                        && t.width_q == width_q
                        && t.layout_gen == self.layout_gen
                })
            }) {
                self.extents
                    .set_line_height(index, t.height_px + row_spacing(state, id, config));
            } else if let Some(m) = self
                .memo
                .get(&id)
                .filter(|m| m.matches_row(state, id, width_q, self.layout_gen, mounted, shapes))
            {
                self.extents
                    .set_line_height(index, m.height + row_spacing(state, id, config));
            } else {
                self.extents.clear_line_height(index);
            }
            self.pending_updates += 1;
        }
        self.restore(state, self.anchor);
    }
    pub fn changed(
        &mut self,
        (old, new): (&DocState, &DocState),
        c: &doc::Commit,
        config: &RichEditorConfig,
        shapes: &shaping::Shapes,
        pool: &code_pool::Pool,
        undo: bool,
    ) {
        let anchor = self.anchor.or_else(|| self.capture(old));
        self.anchor = anchor.filter(|(id, _)| row(new, *id).is_some());
        let mut restore = Vec::new();
        for &id in c.touched_blocks() {
            if new.block_by_id(id).is_err() {
                self.memo.remove(&id);
                if let Some(bucket) = self.detached.remove(&id) {
                    restore.extend(bucket);
                }
            }
        }
        for step in c.mapping().steps() {
            if let doc::StepMap::Convert(id, _) = step {
                self.memo.remove(id);
                self.pending_queries += 1;
                if let Some(index) = row(old, *id) {
                    self.extents.clear_line_height(index);
                    self.pending_updates += 1;
                }
            }
        }
        // Travel refreshes content stamps even for pure relocations.
        let relocation = c
            .mapping()
            .steps()
            .iter()
            .all(|m| matches!(m, doc::StepMap::Move(_)));
        fn drain_collapsed_ancestors(
            detached: &mut HashMap<Id, Vec<Id>>,
            state: &DocState,
            mut at: Id,
            out: &mut Vec<Id>,
        ) {
            if let Some(bucket) = detached.remove(&at) {
                out.extend(bucket);
            }
            while let Ok(ParentId::Block(parent)) = state.parent_of(at) {
                if let Some(bucket) = detached.remove(&parent) {
                    out.extend(bucket);
                }
                at = parent;
            }
        }
        for step in c.mapping().steps() {
            match step {
                doc::StepMap::Convert(id, _)
                    if new
                        .block_by_id(*id)
                        .is_ok_and(|n| !matches!(n.kind(), Kind::Toggle { collapsed: true })) =>
                {
                    if let Some(bucket) = self.detached.remove(id) {
                        restore.extend(bucket);
                    }
                }
                doc::StepMap::Move(id) => {
                    drain_collapsed_ancestors(&mut self.detached, old, *id, &mut restore);
                }
                doc::StepMap::Split(a, _, b, _) | doc::StepMap::Join(a, b, _, _) => {
                    drain_collapsed_ancestors(&mut self.detached, old, *a, &mut restore);
                    drain_collapsed_ancestors(&mut self.detached, old, *b, &mut restore);
                }
                _ => {}
            }
        }
        // Descending splices keep every remaining index in the input snapshot.
        for change in c
            .row_changes()
            .into_iter()
            .flat_map(|d| d.iter_changed_ranges_rev())
        {
            let before = change.old_from..change.old_to;
            let after = change.new_from..change.new_to;
            let (r, inserted) = if undo {
                (after, before.len())
            } else {
                (before, after.len())
            };
            // Keep measured identities across a fold or move. Neither the
            // unmeasured gaps nor unrelated cached rows need a document lookup.
            self.extents.visit_measured(r.clone(), |i| {
                self.pending_queries += 1;
                if let Some(id) = old.row_at_visible_index(i as u64)
                    && self.memo.contains_key(&id)
                {
                    restore.push(id);
                }
            });
            self.extents.apply_line_delta(r.start, r.len(), inserted, 0);
            self.pending_updates += 1;
        }
        restore.sort_unstable();
        restore.dedup();
        for id in restore {
            if new.block_by_id(id).is_err() {
                continue;
            }
            self.pending_queries += 1;
            let Some(i) = row(new, id) else {
                let mut at = id;
                while let Ok(ParentId::Block(parent)) = new.parent_of(at) {
                    if new
                        .block_by_id(parent)
                        .is_ok_and(|n| matches!(n.kind(), Kind::Toggle { collapsed: true }))
                    {
                        let bucket = self.detached.entry(parent).or_default();
                        if !bucket.contains(&id) {
                            bucket.push(id);
                        }
                        break;
                    }
                    at = parent;
                }
                continue;
            };
            let width_q = effective_width(new, id, self.bounds, config.indent).to_bits();
            let mounted = pool.slots.iter().any(|slot| slot.id == id);
            if let Some(m) = self.memo.get_mut(&id)
                && let Ok(n) = new.block_by_id(id)
            {
                if relocation
                    && m.stamp != n.content_stamp()
                    && old
                        .block_by_id(id)
                        .is_ok_and(|previous| m.stamp == previous.content_stamp())
                {
                    m.stamp = n.content_stamp();
                    if let [(leaf, stamp, _)] = &mut m.cells[..]
                        && *leaf == id
                    {
                        *stamp = m.stamp;
                    }
                }
                if m.matches_row(new, id, width_q, self.layout_gen, mounted, shapes) {
                    self.extents
                        .set_line_height(i, m.height + row_spacing(new, id, config));
                    self.pending_updates += 1;
                }
            }
        }
        // The old or new tail of a table can survive a row splice. Only that
        // shared row changes its trailing space.
        for step in c.mapping().steps() {
            let parent = match step {
                doc::StepMap::InsertSubtree(_, parent, _) => Some(*parent),
                doc::StepMap::DeleteSubtree(id, ..) => {
                    old.parent_of(*id).or_else(|_| new.parent_of(*id)).ok()
                }
                _ => None,
            };
            if let Some(ParentId::Block(table)) = parent
                && new
                    .block_by_id(table)
                    .is_ok_and(|n| matches!(n.kind(), Kind::Table { .. }))
            {
                for s in [old, new] {
                    let owner = ParentId::Block(table);
                    if let Ok(count) = s.child_count(owner)
                        && let Some(last) = s.child(owner, count.saturating_sub(1))
                        && let Some(i) = row(new, last)
                        && let Some(m) = self.memo.get(&last).filter(|m| {
                            let width_q =
                                effective_width(new, last, self.bounds, config.indent).to_bits();
                            let mounted = pool.slots.iter().any(|slot| slot.id == last);
                            m.matches_row(new, last, width_q, self.layout_gen, mounted, shapes)
                        })
                    {
                        self.extents
                            .set_line_height(i, m.height + row_spacing(new, last, config));
                        self.pending_updates += 1;
                    }
                }
            }
        }
        self.restore(new, self.anchor);
        self.hosts.retain(|id, r| {
            new.block_by_id(*id)
                .is_ok_and(|n| n.content_stamp() == r.block_content_stamp)
                && row(new, *id).is_some()
                && row(old, *id) == row(new, *id)
                && same_path(old, new, *id)
        });
    }
}
fn same_path(old: &DocState, new: &DocState, mut id: Id) -> bool {
    loop {
        if old.sibling_index(id) != new.sibling_index(id) || old.parent_of(id) != new.parent_of(id)
        {
            return false;
        }
        let Ok(ParentId::Block(p)) = new.parent_of(id) else {
            return true;
        };
        id = p;
    }
}
fn row_spacing(s: &DocState, id: Id, config: &RichEditorConfig) -> f32 {
    if s.block_by_id(id).is_ok_and(|n| *n.kind() == Kind::TableRow)
        && let Ok(parent) = s.parent_of(id)
        && s.sibling_index(id).unwrap() + 1 < s.child_count(parent).unwrap()
    {
        0.
    } else {
        config.block_spacing
    }
}
pub(super) fn effective_width(s: &DocState, mut id: Id, bounds: Rect, indent: f32) -> f32 {
    if s.block_by_id(id).is_ok_and(|n| *n.kind() == Kind::TableRow)
        && let Ok(ParentId::Block(table)) = s.parent_of(id)
    {
        id = table;
    }
    let mut depth = 0;
    while let Ok(ParentId::Block(parent)) = s.parent_of(id) {
        depth += 1;
        id = parent;
    }
    (bounds.width - 24. - depth as f32 * indent).max(1.)
}
impl RichEditorView {
    /// Change the paragraph base direction on the next frame, keeping the reading anchor.
    pub fn set_direction(&mut self, direction: fret_core::text::TextDirection) {
        if self.config.direction != direction {
            self.config.direction = direction;
            self.paint_rev += 1;
        }
    }
    /// Current vertical scroll offset, in logical pixels.
    pub fn scroll_y(&self) -> f64 {
        self.flow.scroll
    }
    /// Scroll limit using measured heights and estimates for unvisited rows.
    pub fn scroll_limit(&self) -> f64 {
        (self
            .flow
            .extents
            .total_height(self.state().visible_row_count() as usize)
            - self.flow.bounds.height as f64)
            .max(0.)
    }
    /// Scroll to an absolute pixel position.
    pub fn set_scroll(&mut self, y: f64) {
        if y.is_finite() {
            self.flow.pending_caret_reveal = false;
            self.flow.anchor = None;
            self.flow.scroll = y.clamp(0., self.scroll_limit())
        }
    }
    /// Scroll by a wheel or trackpad delta.
    pub fn scroll_by(&mut self, dy: f64) {
        if !dy.is_finite() {
            return;
        }
        self.flow.pending_caret_reveal = false;
        if let Some((_, offset)) = &mut self.flow.anchor {
            *offset += dy;
            self.flow.scroll += dy;
        } else {
            self.set_scroll(self.flow.scroll + dy)
        }
    }
    /// Align a virtual row with the top of the viewport.
    pub fn jump_to_row(&mut self, index: usize) {
        self.flow.pending_caret_reveal = false;
        self.set_scroll(
            self.flow
                .extents
                .line_offset(index.min(self.state().visible_row_count() as usize)),
        )
    }
    /// Scroll just enough to bring the active caret inside the viewport, converging
    /// across unmeasured wrapped rows in a small bounded loop.
    pub fn ensure_caret_visible(&mut self, cache: &mut TextLayoutCache) {
        self.flow.pending_caret_reveal = false;
        let bounds = self.flow.bounds;
        if bounds.width <= 0. || bounds.height <= 0. {
            return;
        }
        let Some(sel) = self.selection else {
            return;
        };
        let display_sel = self.ime.display_selection(self.state(), sel);
        let focus = display_sel[1];
        let Some(index) = row(self.state(), focus.block()) else {
            return;
        };
        if !self.layout_current() {
            self.reprepare_geometry(bounds, cache);
        } else if self.flow.published_selection != Some(display_sel) {
            self.prepare_selection();
        }
        for _ in 0..4 {
            let caret = self.flow.caret.or_else(|| {
                let slot = self.pool.slots.iter_mut().find(|s| s.id == focus.block())?;
                slot.view.primary_caret_rect(cache)
            });
            let Some(caret) = caret else {
                let row_top = self.flow.row_offset(index);
                if row_top < self.flow.scroll {
                    self.prepare_at_row(index, 0., cache);
                } else {
                    let row_bottom = self.flow.row_offset(index + 1);
                    let target = (row_bottom - f64::from(bounds.height)).max(0.);
                    self.set_scroll(target);
                    self.reprepare_geometry(bounds, cache);
                    if !self.flow.items.iter().any(|i| i.id == focus.block()) {
                        self.prepare_at_row(index, 0., cache);
                    }
                }
                continue;
            };
            let top = bounds.y;
            let bottom = bounds.y + bounds.height;
            let delta = if caret.y < top {
                caret.y - top
            } else if caret.y + caret.height > bottom {
                if caret.height > bounds.height {
                    caret.y - top
                } else {
                    caret.y + caret.height - bottom
                }
            } else {
                break;
            };
            if delta.abs() < 0.5 {
                break;
            }
            let prev = self.flow.scroll;
            self.set_scroll(prev + f64::from(delta));
            if (self.flow.scroll - prev).abs() < 0.5 {
                if delta > 0. && self.flow.scroll == self.scroll_limit() {
                    let row_offset =
                        (self.flow.scroll - self.flow.row_offset(index) + f64::from(delta)).max(0.);
                    self.prepare_at_row(index, row_offset, cache);
                    if (self.flow.scroll - prev).abs() < 0.5 {
                        break;
                    }
                    continue;
                }
                break;
            }
            self.reprepare_geometry(bounds, cache);
        }
    }
    // Navigation needs a specific row even when the estimated document tail
    // would clamp a normal scroll above an unmeasured tall predecessor.
    pub(super) fn prepare_at_row(&mut self, index: usize, dy: f64, cache: &mut TextLayoutCache) {
        if let Some(id) = self.state().row_at_visible_index(index as u64) {
            self.flow.anchor = Some((id, dy));
            self.flow.scroll = self.flow.row_offset(index) + dy;
            self.reprepare_geometry(self.flow.bounds, cache);
        }
    }
    /// First visible row and offset into it.
    pub fn reading_anchor(&self) -> Option<(Id, f64)> {
        self.flow.capture(self.state())
    }
    /// Prepare visible geometry and advance the shared syntax scheduler once.
    pub fn prepare_frame(&mut self, bounds: Rect, cache: &mut TextLayoutCache) -> FrameStats {
        self.prepare_frame_inner(bounds, cache, true)
    }
    /// Refresh layout, selections and chrome without spending another syntax budget.
    pub fn reprepare_geometry(&mut self, bounds: Rect, cache: &mut TextLayoutCache) -> FrameStats {
        self.prepare_frame_inner(bounds, cache, false)
    }
    fn prepare_frame_inner(
        &mut self,
        bounds: Rect,
        cache: &mut TextLayoutCache,
        step_syntax: bool,
    ) -> FrameStats {
        let s = self.doc.snapshot();
        let count = s.visible_row_count() as usize;
        let f = &mut self.flow;
        if step_syntax {
            f.rounds = 0;
        }
        f.frame += 1;
        let previous = (f.bounds, f.published_scroll, f.caret, f.layout_gen);
        f.stats = FrameStats {
            extent_updates: std::mem::take(&mut f.pending_updates),
            row_queries: std::mem::take(&mut f.pending_queries),
            inline_bucket_visits: std::mem::take(&mut self.shapes.bucket_visits),
            ..Default::default()
        };
        f.items.clear();
        f.anchor = f.anchor.or_else(|| f.capture(&s));
        if f.direction != self.config.direction
            || f.bounds.width != bounds.width
            || f.scope != cache.font_scope()
            || f.dictionary != cache.dictionary_revision()
        {
            f.direction = self.config.direction;
            f.scope = cache.font_scope();
            f.dictionary = cache.dictionary_revision();
            f.reset_metrics(&s);
        }
        f.bounds = bounds;
        let mut top = f
            .anchor
            .and_then(|(id, _)| row(&s, id))
            .unwrap_or_else(|| f.extents.line_at_offset(f.scroll, count));
        for slot in &mut self.pool.slots {
            slot.visible = false;
        }
        let over = self.config.overscan_rows;
        let mut i = top;
        let mut beyond = 0;
        while i < count {
            let y = self.flow.extents.line_offset(i) - self.flow.scroll;
            if i > top && y >= bounds.height as f64 {
                if beyond >= over {
                    break;
                }
                beyond += 1
            }
            self.flow.stats.row_queries += 1;
            let id = s.row_at_visible_index(i as u64).unwrap();
            if y < bounds.height as f64
                && y + f64::from(self.flow.extents.line_height(i)) > 0.
                && s.block_by_id(id).unwrap().code().is_some()
            {
                self.mount_visible(id);
            }
            self.measure_row(&s, i, id, cache);
            if i == top {
                self.flow.restore(&s, self.flow.anchor);
                let end = self.flow.extents.line_offset(i + 1);
                if self.flow.scroll >= end || y > 0. {
                    self.flow.scroll = self.flow.scroll.clamp(0., self.scroll_limit());
                    let actual = self.flow.extents.line_at_offset(self.flow.scroll, count);
                    self.flow.anchor = None;
                    if actual != top {
                        self.flow.items.clear();
                        top = actual;
                        i = actual;
                        continue;
                    }
                }
            }
            i += 1;
        }
        // A shorter document can move the final clamp above the anchor. Fill
        // that space before clamping, preserving each grid's column order.
        let suffix = self.flow.items.len();
        let mut first = top;
        while first > 0 {
            let visible = self.flow.extents.line_offset(first) > self.scroll_limit();
            if !visible && top - first >= over {
                break;
            }
            first -= 1;
            self.flow.stats.row_queries += 1;
            let id = s.row_at_visible_index(first as u64).unwrap();
            if visible && s.block_by_id(id).unwrap().code().is_some() {
                self.mount_visible(id);
            }
            let start = self.flow.items.len();
            self.flow.scroll += self.measure_row(&s, first, id, cache);
            self.flow.items[start..].reverse();
        }
        self.flow.items[suffix..].reverse();
        self.flow.items.rotate_left(suffix);
        self.set_scroll(self.flow.scroll);
        let f = &mut self.flow;
        for item in &mut f.items {
            f.stats.row_queries += 1;
            let i = row(&s, item.row_id).unwrap();
            let y = bounds.y + (f.extents.line_offset(i) - f.scroll) as f32;
            item.rect.y = y;
            item.row_rect.y = y;
            item.origin[1] += y
        }
        f.hosts
            .retain(|id, _| f.items.iter().any(|i| i.id == *id && !i.replaced_object));
        let cap = self.config.shape_cache_capacity.max(f.items.len());
        if self.shapes.entries.len() > cap {
            let mut stale: Vec<_> = self
                .shapes
                .entries
                .iter()
                .filter(|(_, e)| e.used != f.frame)
                .map(|(id, e)| (e.used, *id))
                .collect();
            stale.sort_unstable();
            for (_, id) in stale.into_iter().take(self.shapes.entries.len() - cap) {
                self.shapes.entries.remove(&id);
            }
        }
        self.prepare_code(cache, step_syntax);
        self.prepare_selection();
        self.flow.prepared = Some((s.revision(), self.ime.generation));
        self.publish_runs();
        self.update_authoring_geometry();
        if self.config.show_authoring_chrome {
            self.prepare_chrome(cache);
        }
        let f = &mut self.flow;
        f.stats.shape_hits = f.stats.cache_hits;
        f.stats.shape_misses = f.stats.shape_count;
        let selection = self.selection.map(|p| self.ime.display_selection(&s, p));
        let visible = || {
            f.items
                .iter()
                .filter(|i| i.rect.intersection(bounds).is_some())
                .map(|i| (i.id, i.rect, self.shapes.entries[&i.id].semantic_gen))
        };
        if previous != (bounds, f.scroll, f.caret, f.layout_gen)
            || selection != f.published_selection
            || !f.published_leaves.iter().copied().eq(visible())
        {
            f.geometry_gen += 1;
            f.published_leaves.clear();
            f.published_leaves.extend(visible());
            f.published_selection = selection;
        }
        f.published_scroll = f.scroll;
        if self.flow.pending_caret_reveal && bounds.width > 0. && bounds.height > 0. {
            self.ensure_caret_visible(cache);
        }
        self.flow.stats
    }
    fn measure_row(
        &mut self,
        s: &DocState,
        index: usize,
        id: Id,
        cache: &mut TextLayoutCache,
    ) -> f64 {
        let first = self.flow.items.len();
        let height = self.prepare_row(s, index, id, cache);
        let items = &self.flow.items[first..];
        if items.is_empty() || items.iter().any(|item| item.splice.is_some()) {
            self.flow.provisional.insert(id);
        }
        if self.flow.extents.measured(index) && self.flow.extents.line_height(index) == height {
            return 0.;
        }
        self.flow.stats.extent_updates += 1;
        self.flow.extents.set_line_height(index, height)
    }
    fn prepare_row(
        &mut self,
        s: &DocState,
        index: usize,
        id: Id,
        cache: &mut TextLayoutCache,
    ) -> f32 {
        let n = s.block_by_id(id).unwrap();
        let mut gap = None;
        let mut replaced_object = false;
        if n.kind().atomic() && self.ime.overlay(s, n).is_some() {
            let [a, b] = self.ime.visible().unwrap().committed_target;
            if id != a.block() {
                // No item means no control, hit target, host lease or semantic run.
                return self.config.block_spacing.max(1.);
            }
            replaced_object = a.offset() == 0 && a != b;
            if !replaced_object {
                gap = Some(a.offset());
            }
        }
        let table = *n.kind() == Kind::TableRow;
        let columns = if table && let Ok(ParentId::Block(parent)) = s.parent_of(id) {
            s.block_by_id(parent).unwrap().content_stamp()
        } else {
            0
        };
        let bounds = self.flow.bounds;
        let width = effective_width(s, id, bounds, self.config.indent);
        let rtl = self.config.direction == fret_core::text::TextDirection::Rtl;
        let x = bounds.x
            + if rtl {
                12.
            } else {
                (bounds.width - width - 12.).max(12.)
            };
        let (pad, top, bottom) = match n.kind() {
            Kind::TableRow => {
                let p = self.config.cell_padding;
                (p, p, p)
            }
            Kind::CodeBlock { .. } => (14., CODE_HEADER, CODE_PADDING),
            Kind::Callout { .. } => (14., 10., 10.),
            Kind::Quote => (12., 2., 2.),
            Kind::Toggle { .. }
            | Kind::BulletListItem
            | Kind::TaskListItem { .. }
            | Kind::OrderedListItem { .. } => (self.config.indent.max(24.), 0., 0.),
            _ => (0., 0., 0.),
        };
        let count = if table { n.child_count() } else { 1 };
        let col = width / count as f32;
        let w = (col - 2. * pad).max(1.);
        let start = self.flow.items.len();

        let header = table && s.sibling_index(id) == Ok(0);
        for j in 0..count {
            let leaf = if table {
                s.child(ParentId::Block(id), j).unwrap()
            } else {
                id
            };
            let lx = x + (if rtl { count - j - 1 } else { j }) as f32 * col;

            self.flow.items.push(Item {
                id: leaf,
                row_id: id,
                rect: Rect::new(lx, 0., col, 0.),
                row_rect: Rect::new(x, 0., width, 0.),
                origin: [lx + pad, top],
                width: w,
                header,
                gap,
                replaced_object,
                splice: self
                    .ime
                    .overlay(s, s.block_by_id(leaf).unwrap())
                    .map(|(range, text)| ([range.start, range.end], text.len())),
            });
        }
        let spacing = row_spacing(s, id, &self.config);
        let stamp = n.content_stamp();
        let width_q = width.to_bits();
        let items = &self.flow.items[start..];
        let composing = items
            .iter()
            .any(|i| self.ime.overlay(s, s.block_by_id(i.id).unwrap()).is_some());
        let mounted = self.uses_code(id);
        let memo = self
            .flow
            .memo
            .get(&id)
            .filter(|m| {
                !composing
                    && m.matches_row(s, id, width_q, self.flow.layout_gen, mounted, &self.shapes)
            })
            .map(|m| m.height);
        let mut height = 0f32;
        let y = (self.flow.extents.line_offset(index) - self.flow.scroll) as f32 + top;
        for index in start..self.flow.items.len() {
            let leaf = self.flow.items[index].id;
            if memo.is_some() && self.touch(leaf, cache) {
                continue;
            }
            height = height.max(self.measure(leaf, w, y, index, cache));
        }
        if mounted {
            height = self.measure_code(id, w, bounds.y + y, cache);
        }
        let f = &mut self.flow;
        f.stats.visited_rows += 1;
        let items = &mut f.items[start..];
        height = height
            .max(self.config.body_size * self.config.text_scale * self.config.line_height)
            + top
            + bottom;
        if !replaced_object && matches!(n.kind(), Kind::CustomHostBlock { .. }) {
            if f.hosts
                .get(&id)
                .is_some_and(|t| t.width_q != width_q || t.block_content_stamp != stamp)
            {
                f.hosts.remove(&id);
            }
            let t = f.hosts.entry(id).or_insert_with(|| HostBlockHeightReceipt {
                doc_id: s.doc_id(),
                view_id: self.view_id,
                block_id: id,
                mount_lease_id: unique(),
                block_content_stamp: stamp,
                width_q,
                layout_gen: f.layout_gen,
                request_seq: 0,
                height_px: 64.,
            });
            height = t.height_px;
        } else if let Some(h) = memo {
            if mounted {
                f.memo.get_mut(&id).unwrap().height = height;
            } else {
                height = h;
            }
            f.stats.height_hits += 1;
            f.stats.height_memo_hits += 1;
        } else if !composing {
            let cells = items
                .iter()
                .map(|i| {
                    (
                        i.id,
                        s.block_by_id(i.id).unwrap().content_stamp(),
                        self.shapes.generation(i.id),
                    )
                })
                .collect();
            f.memo.insert(
                id,
                RowHeightMemo {
                    doc: s.doc_id(),
                    width_q,
                    columns,
                    stamp,
                    cells,
                    layout_gen: f.layout_gen,
                    mounted,
                    height,
                },
            );
        }
        for i in items {
            if let Some(gap) = i.gap {
                let paragraph = self.shapes.entries[&id].paragraph.height();
                let atomic = if n.kind() == &Kind::Divider {
                    self.config.body_size * self.config.text_scale * self.config.line_height
                } else {
                    height
                };
                i.origin[1] = if gap == 1 { atomic } else { 0. };
                height = atomic + paragraph;
            }
            i.rect.height = height;
            i.row_rect.height = height
        }
        height + spacing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doc::{Block, TableMutation};
    fn heights(v: &RichEditorView) -> Vec<f32> {
        (0..v.state().visible_row_count() as usize)
            .map(|i| v.flow.extents.line_height(i))
            .collect()
    }
    #[test]
    fn structural_steps_compose_visible_intervals_and_rescue_folded_measurements() {
        let toggle = Kind::Toggle { collapsed: true };
        let mut blocks = vec![Block::default(); 120];
        blocks[0] = Block::new(toggle.clone(), "hidden").with_children(vec![Block::default(); 3]);
        blocks[1] = Block::new(Kind::Paragraph, &"first ".repeat(130));
        blocks[2] = Block::new(Kind::Paragraph, &"second ".repeat(70));
        blocks[4] = Block::new(Kind::Paragraph, &"marker ".repeat(80));
        let doc = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            blocks,
        )
        .unwrap();
        let mut v = RichEditorView::new(doc, Default::default(), Default::default());
        let mut cache = TextLayoutCache::with_bundled_fonts();
        v.prepare_frame(Rect::new(0., 0., 260., 10000.), &mut cache);
        let original = heights(&v);
        assert!(original[1] > original[3] && original[2] > original[3]);
        let small = Rect::new(0., 0., 260., 80.);
        v.prepare_frame(small, &mut cache);
        v.jump_to_row(80);
        v.prepare_frame(small, &mut cache);
        let root = ParentId::Root;
        let parent = ParentId::Block(v.state().child(root, 0).unwrap());
        v.apply(Step::WrapInContainer(parent, 0..2, Kind::Quote))
            .unwrap();
        assert_eq!(heights(&v), original);
        let hidden = v.state().child(parent, 0).unwrap();
        v.apply(Step::UnwrapContainer(hidden)).unwrap();
        for undo in [true, true, false, false] {
            assert!(if undo { v.undo() } else { v.redo() }.unwrap());
            assert_eq!(heights(&v), original);
        }
        let old = v.doc.snapshot();
        let commit = v
            .doc
            .transact(
                [
                    Step::insert(root, 1, Block::default()),
                    Step::WrapInContainer(root, 1..3, toggle.clone()),
                ],
                doc::HistoryPolicy::Record,
            )
            .unwrap();
        v.after_change(&old, &commit, false);
        let mut expected = original.clone();
        expected[1] = v.flow.extents.default_line_height();
        assert_eq!(heights(&v), expected);
        for undo in [true, false, true] {
            assert!(if undo { v.undo() } else { v.redo() }.unwrap());
            assert_eq!(&heights(&v), if undo { &original } else { &expected });
        }
        v.apply(Step::WrapInContainer(root, 1..3, toggle)).unwrap();
        let wrapper = v.state().child(root, 1).unwrap();
        expected.remove(2);
        assert_eq!(heights(&v), expected);
        v.apply(Step::UnwrapContainer(wrapper)).unwrap();
        assert_eq!(heights(&v), original);
        assert!(v.undo().unwrap());
        assert_eq!(heights(&v), expected);
        assert!(v.redo().unwrap());
        assert_eq!(heights(&v), original);
        assert!(v.prepare_frame(small, &mut cache).row_queries < 80);
    }
    #[test]
    fn offscreen_structural_deltas_match_all_row_heights() {
        let mut blocks = vec![Block::default(); 100];
        blocks[4] = Block::new(Kind::Paragraph, &"tall paragraph ".repeat(50));
        blocks[11] = Block::table(vec![vec!["original"], vec!["second"]]);
        let d = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            blocks,
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let mut c = TextLayoutCache::with_bundled_fonts();
        let all = Rect::new(0., 0., 260., 10000.);
        let small = Rect::new(0., 0., 260., 120.);
        v.prepare_frame(all, &mut c);
        let initial = heights(&v);
        assert!(initial[4] > initial[5]);
        v.prepare_frame(small, &mut c);
        v.jump_to_row(80);
        v.prepare_frame(small, &mut c);
        let id = v.state().child(ParentId::Root, 4).unwrap();
        v.apply(Step::MoveSubtree(id, ParentId::Root, 17)).unwrap();
        let mut moved = initial.clone();
        let h = moved.remove(4);
        moved.insert(18, h);
        assert_eq!(heights(&v), moved);
        v.undo().unwrap();
        assert_eq!(heights(&v), initial);
        v.redo().unwrap();
        assert_eq!(heights(&v), moved);
        v.undo().unwrap();
        let table = v.state().child(ParentId::Root, 11).unwrap();
        let grid = Block::table(vec![vec![&"long cell ".repeat(90)], vec!["new"]]);
        v.apply(Step::TableStructurePatch(
            table,
            TableMutation::ReplaceGrid(Box::new(grid)),
        ))
        .unwrap();
        let mut estimated = initial.clone();
        estimated[11..13].fill(v.flow.extents.default_line_height());
        assert_eq!(heights(&v), estimated);
        v.undo().unwrap();
        assert_eq!(heights(&v), estimated);
        v.redo().unwrap();
        assert_eq!(heights(&v), estimated);
        v.set_scroll(0.);
        v.prepare_frame(all, &mut c);
        assert!(heights(&v)[11] > initial[11]);
        for i in 0..v.state().visible_row_count() {
            let id = v.state().row_at_visible_index(i).unwrap();
            assert_eq!(
                v.flow.extents.line_height(i as usize),
                v.query().block_rect(id).unwrap().height + row_spacing(v.state(), id, &v.config)
            );
        }
        v.prepare_frame(small, &mut c);
        v.jump_to_row(80);
        v.prepare_frame(small, &mut c);
        v.apply(Step::TableStructurePatch(
            table,
            TableMutation::InsertColumn {
                index: 1,
                column: "second".into(),
                cells: vec![Block::new(Kind::TableCell, ""); 2],
            },
        ))
        .unwrap();
        assert_eq!(heights(&v), estimated);
        v.undo().unwrap();
        v.prepare_frame(all, &mut c);
        assert!(heights(&v)[11] > initial[11]);
    }
    #[test]
    fn ensure_caret_visible_reveals_wrapped_paragraph_caret_on_typing_and_navigation() {
        let mut c = TextLayoutCache::with_bundled_fonts();
        let long = "wrapping paragraph words ".repeat(40);
        let d = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![
                Block::new(Kind::Paragraph, &long),
                Block::new(Kind::Paragraph, &long),
            ],
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let bounds = Rect::new(0., 0., 220., 100.);
        v.prepare_frame(bounds, &mut c);

        let first_id = v.state().editable_at(0).unwrap().id();
        let first_end = v.state().block_by_id(first_id).unwrap().end();
        v.set_selection(
            Point::new(first_id, first_end),
            Point::new(first_id, first_end),
        )
        .unwrap();
        v.insert_text(" tail words that stay visible").unwrap();
        v.prepare_frame(bounds, &mut c);

        assert!(v.scroll_y() > 0.);
        let caret = v.flow.caret.expect("caret visible after typing");
        assert!(caret.y >= bounds.y - 0.5);
        assert!(caret.y + caret.height <= bounds.y + bounds.height + 0.5);

        let second_id = v.state().editable_at(1).unwrap().id();
        v.set_selection(Point::new(second_id, 0), Point::new(second_id, 0))
            .unwrap();
        v.set_scroll(0.);
        v.prepare_frame(bounds, &mut c);
        v.key(RichKey::Right, false, &mut c).unwrap();
        let caret = v.flow.caret.expect("caret visible after navigation");
        assert!(caret.y >= bounds.y - 0.5);
        assert!(caret.y + caret.height <= bounds.y + bounds.height + 0.5);
    }
    #[test]
    fn set_focused_propagates_to_mounted_code_slots() {
        let mut c = TextLayoutCache::with_bundled_fonts();
        let d = RichDocument::new(
            doc::DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![Block::new(
                Kind::CodeBlock {
                    language: "rs".into(),
                },
                "fn main() {}\n",
            )],
        )
        .unwrap();
        let mut v = RichEditorView::new(d, Default::default(), Default::default());
        let code_id = v.state().editable_at(0).unwrap().id();
        assert!(matches!(v.promote(code_id), PromotionOutcome::Mounted(_)));
        v.prepare_frame(Rect::new(0., 0., 300., 200.), &mut c);
        assert!(v.mounted(code_id).unwrap().is_focused());
        v.set_focused(false);
        assert!(!v.mounted(code_id).unwrap().is_focused());
        v.set_focused(true);
        assert!(v.mounted(code_id).unwrap().is_focused());
    }
}
