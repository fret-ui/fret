//! Revision-local extension ink and per-line inlays.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Signed endpoint deltas in a single B+ prefix tree supporting logarithmic
/// window seeks and lazy suffix shifting.
#[derive(Debug, Default)]
pub struct SourceCoverage {
    prefix: crate::prefix_tree::Tree<usize, i64, 1>,
    edge_count: usize,
    #[cfg(test)]
    visits: std::cell::Cell<usize>,
}
impl crate::prefix_tree::Weight<1> for i64 {
    fn weight(&self) -> [f64; 1] {
        [*self as f64]
    }
}
impl SourceCoverage {
    /// Returns whether no active ranges are stored.
    pub fn is_empty(&self) -> bool {
        self.edge_count == 0
    }
    /// Number of active ranges covering this position.
    pub fn count(&self, at: usize) -> usize {
        let (sum, _visited) = self.prefix.scan(|k, _| k <= at, |_, _, _| false);
        #[cfg(test)]
        self.visits.set(_visited);
        sum[0] as usize
    }
    /// Add a range or retire a previously added range.
    pub fn update(&mut self, range: Range<usize>, add: bool) {
        if range.is_empty() {
            return;
        }
        let delta = if add { 1 } else { -1 };
        for (at, change) in [(range.start, delta), (range.end, -delta)] {
            let count = &mut self.edge_count;
            self.prefix.update(at, |existing| {
                let next = existing.unwrap_or(0) + change;
                match (existing.is_some(), next != 0) {
                    (false, true) => *count += 1,
                    (true, false) => *count -= 1,
                    _ => {}
                }
                (next != 0).then_some(next)
            });
        }
    }
    /// Returns whether any active range or endpoint touches the closed interval `[from, to]`.
    pub fn intersects_closed(&self, from: usize, to: usize) -> bool {
        if self.is_empty() || from > to {
            return false;
        }
        let cursor = self.prefix.cursor_from(from);
        if cursor.sum_before()[0] as i64 > 0 {
            return true;
        }
        cursor.peek_key().is_some_and(|k| k <= to)
    }
    /// Returns whether any active half-open line range covers any line in `lines`.
    pub fn intersects_lines(&self, lines: &Range<usize>) -> bool {
        if self.is_empty() || lines.is_empty() {
            return false;
        }
        let mut cursor = self.prefix.cursor_from(lines.start);
        let mut depth = cursor.sum_before()[0] as i64;
        if cursor.peek_key() == Some(lines.start)
            && let Some((_, &delta)) = cursor.next_entry()
        {
            depth += delta;
        }
        if depth > 0 {
            return true;
        }
        cursor.peek_key().is_some_and(|k| k < lines.end)
    }
    /// Lazily shifts all byte ranges across `desc` in `O(edits * log N)` with zero
    /// heap allocation when no changed range intersects or touches any stored range.
    /// Returns `false` without mutating if any range intersects `desc`.
    pub fn shift_untouched_bytes(&mut self, desc: &ChangeDesc) -> bool {
        if self.is_empty() || desc.is_empty() {
            return true;
        }
        for c in desc.iter_changed_ranges() {
            if self.intersects_closed(c.old_from, c.old_to) {
                return false;
            }
        }
        for c in desc.iter_changed_ranges_rev() {
            let delta = (c.new_to - c.new_from) as isize - (c.old_to - c.old_from) as isize;
            if delta != 0 {
                self.prefix.shift_suffix(c.old_to.saturating_add(1), delta);
            }
        }
        true
    }
    /// Lazily shifts all line ranges across aligned `runs` in `O(runs * log N)` when
    /// no changed line run intersects any stored line interval or boundary collision.
    /// Returns `false` without mutating if any line interval intersects `runs`.
    pub fn shift_untouched_lines(&mut self, runs: &[(Range<usize>, Range<usize>)]) -> bool {
        if self.is_empty() || runs.is_empty() {
            return true;
        }
        for (o, n) in runs {
            if o.is_empty() {
                if self.intersects_closed(o.start, o.start) {
                    return false;
                }
            } else if n.is_empty() {
                if self.intersects_closed(o.start, o.end) {
                    return false;
                }
            } else if self.intersects_lines(o) {
                return false;
            }
        }
        for (o, n) in runs.iter().rev() {
            let delta = n.len() as isize - o.len() as isize;
            if delta != 0 {
                self.prefix.shift_suffix(o.end, delta);
            }
        }
        true
    }
    /// Disjoint occupied portions of a source window, clipped to the window.
    pub fn intervals(&self, range: Range<usize>) -> impl Iterator<Item = Range<usize>> + '_ {
        let mut cursor = self.prefix.cursor_from(range.start);
        let mut depth = cursor.sum_before()[0] as i64;
        if cursor.peek_key() == Some(range.start)
            && let Some((_, &delta)) = cursor.next_entry()
        {
            depth += delta;
        }
        #[cfg(test)]
        self.visits.set(cursor.inspected());
        let mut start = (depth > 0 && range.start < range.end).then_some(range.start);
        std::iter::from_fn(move || {
            while let Some(at) = cursor.peek_key() {
                if at >= range.end {
                    break;
                }
                let (_, &delta) = cursor.next_entry().unwrap();
                #[cfg(test)]
                self.visits.set(cursor.inspected());
                depth += delta;
                if depth > 0 {
                    start.get_or_insert(at);
                } else if let Some(left) = start.take() {
                    return Some(left..at);
                }
            }
            start
                .take()
                .filter(|&s| s < range.end)
                .map(|s| s..range.end)
        })
    }
}

#[derive(Default)]
pub(super) struct OwnerMarks {
    ink: SourceCoverage,
    style: Decoration,
    // Keyed by the byte offset of the line start. Points never cross lines.
    lines: BTreeMap<usize, RangeSet<Decoration>>,
    ticks: BTreeSet<(usize, u64)>,
    waiting: BTreeSet<usize>,
    dirty: BTreeSet<usize>,
}
impl OwnerMarks {
    pub(super) fn between(
        &self,
        from: usize,
        to: usize,
    ) -> impl Iterator<Item = (usize, usize, &Decoration)> {
        let first = self
            .lines
            .range(..=from)
            .next_back()
            .map_or(from, |(&at, _)| at);
        self.ink
            .intervals(from..to)
            .map(|r| (r.start, r.end, &self.style))
            .chain(
                self.lines
                    .range(first..=to)
                    .flat_map(move |(_, set)| set.iter_between(from, to)),
            )
    }
}
impl EditorView {
    /// Update one reference to a source range sharing this owner's foreground.
    pub fn update_owner_ink(
        &mut self,
        owner: BlockOwnerId,
        range: Range<usize>,
        color: Rgba8,
        add: bool,
    ) {
        let marks = self.ide.incremental.entry(owner).or_default();
        marks.style = Decoration::syntax(color);
        marks.ink.update(range, add);
        self.needs_layout = true;
    }
    /// Inline labels and boxes already occupying a logical line under other owners.
    pub fn owner_inline_usage(
        &self,
        line: usize,
        excluding: BlockOwnerId,
    ) -> impl Iterator<Item = &Decoration> {
        let bytes = self.rope.line_content_range(line).unwrap_or_default();
        self.ide
            .incremental
            .iter()
            .filter(move |(id, _)| **id != excluding)
            .filter_map(move |(_, marks)| marks.lines.get(&bytes.start))
            .flat_map(|set| set.iter().map(|(_, _, d)| d))
            .chain(
                self.ide
                    .owner_decorations
                    .iter()
                    .filter(move |(id, _)| **id != excluding)
                    .flat_map(move |(_, set)| set.iter_between(bytes.start, bytes.end))
                    .filter_map(|(a, b, d)| (a == b).then_some(d)),
            )
    }
    /// Lines where peer capacity changed since this owner last synchronized.
    pub fn take_owner_inline_changes(&mut self, owner: BlockOwnerId) -> BTreeSet<usize> {
        self.ide
            .incremental
            .get_mut(&owner)
            .map(|m| std::mem::take(&mut m.dirty))
            .unwrap_or_default()
    }
    pub(super) fn notify_inline_peers(&mut self, owner: BlockOwnerId, line: usize) {
        let Some(at) = self.rope.line_start_byte(line) else {
            return;
        };
        for (&id, marks) in &mut self.ide.incremental {
            if id != owner && (marks.waiting.contains(&line) || marks.lines.contains_key(&at)) {
                marks.dirty.insert(line);
            }
        }
    }
    /// Replace a single line's point inlays and subscribe to changes in available capacity.
    pub fn set_owner_inline_line(
        &mut self,
        owner: BlockOwnerId,
        line: usize,
        points: RangeSet<Decoration>,
        waiting: bool,
    ) {
        let Some(at) = self.rope.line_start_byte(line) else {
            return;
        };
        let marks = self.ide.incremental.entry(owner).or_default();
        if waiting {
            marks.waiting.insert(line);
        } else {
            marks.waiting.remove(&line);
        }
        if marks
            .lines
            .get(&at)
            .map_or(!points.is_empty(), |old| old != &points)
        {
            if points.is_empty() {
                marks.lines.remove(&at);
            } else {
                marks.lines.insert(at, points);
            }
            self.notify_inline_peers(owner, line);
            self.invalidate_owner_metrics(line..=line);
        }
    }
    pub(super) fn clear_incremental_marks(&mut self, owner: BlockOwnerId) {
        self.ide.reset_owners.remove(&owner);
        if let Some(marks) = self.ide.incremental.remove(&owner) {
            for (line, id) in marks.ticks {
                self.ide.pending_ticks.insert((line, owner, id), None);
            }
            for at in marks.lines.into_keys() {
                let line = self.rope.byte_to_line(at);
                self.notify_inline_peers(owner, line);
                self.invalidate_owner_metrics(line..=line);
            }
            self.needs_layout = true;
        }
    }
    /// Returns whether `owner`'s incremental marks were reset by an edit since last check.
    pub fn take_owner_marks_reset(&mut self, owner: BlockOwnerId) -> bool {
        self.ide.reset_owners.remove(&owner)
    }
    /// Composes document edits from `(from_revision, from_rope)` to the current synchronized
    /// revision if the revision log still holds the contiguous chain.
    pub fn compose_changes_since(
        &self,
        from_revision: u64,
        from_rope: RopeId,
    ) -> Option<ChangeDesc> {
        let store = self.store.try_borrow().ok()?;
        let doc = store.document(self.doc)?;
        if doc.revision() != self.revision || doc.rope().id() != self.rope.id() {
            return None;
        }
        if from_revision == self.revision {
            return (from_rope == self.rope.id()).then(|| ChangeDesc::empty(self.rope.len_bytes()));
        }
        let log = doc.revision_log();
        if !log.matches_snapshot(from_revision, from_rope) {
            return None;
        }
        match log.rebase_since(from_revision) {
            RebaseResult::Composed(desc) => Some(desc),
            _ => None,
        }
    }
    /// Incrementally remaps untouched incremental owners across `desc` and retires any
    /// owner whose marks intersect the edit or cannot be shifted cleanly.
    /// Returns old-coordinate lines whose inline metrics were retired.
    pub(super) fn remap_incremental_marks(
        &mut self,
        old: &Rope,
        desc: &ChangeDesc,
        endings: bool,
    ) -> BTreeSet<usize> {
        let mut retired = std::mem::take(&mut self.work.pending_metrics);
        let mut peer_notifications = Vec::new();
        for (&owner, set) in &self.ide.owner_decorations {
            for (from, to, mark) in set.iter() {
                if mark.style_class() == StyleClass::MetricAffecting {
                    let start_line = old.byte_to_line(from);
                    let end_line = old.byte_to_line(to);
                    retired.extend(start_line..=end_line);
                    if from == to {
                        peer_notifications.push((owner, start_line));
                    }
                }
            }
        }
        self.ide.owner_decorations.clear();
        if self.ide.incremental.is_empty() {
            self.ide.pending_ticks.clear();
            self.frame.owner_overview = Default::default();
            return retired;
        }
        let runs = (!endings)
            .then(|| desc.line_runs(old, &self.rope, false))
            .flatten();
        let same_lines = runs
            .as_deref()
            .is_some_and(|rs| rs.iter().all(|(o, n)| o == n));
        let mut reset = Vec::new();
        let mut shifted_tick_owners = BTreeSet::new();
        for (&owner, marks) in &mut self.ide.incremental {
            let Some(runs) = runs.as_deref() else {
                reset.push(owner);
                continue;
            };
            // Inline line entries require exact line-content eligibility checks on edit;
            // fall back cleanly for owners with active inline lines on touched lines or
            // line-count changes, and shift untouched same-line inline offsets directly.
            let inline_ok = if marks.lines.is_empty() && marks.waiting.is_empty() {
                true
            } else if !same_lines {
                false
            } else {
                let touched = runs.iter().any(|(o, _)| {
                    marks.waiting.range(o.start..o.end).next().is_some()
                        || old.line_start_byte(o.start).is_some_and(|start| {
                            if let Some(end) = old.line_start_byte(o.end) {
                                marks.lines.range(start..end).next().is_some()
                            } else {
                                // Final logical line includes any empty trailing-line key at EOF.
                                marks.lines.range(start..).next().is_some()
                            }
                        })
                });
                !touched
            };
            let ticks_disjoint = !runs
                .iter()
                .any(|(o, _)| marks.ticks.range((o.start, 0)..(o.end, 0)).next().is_some());
            if !inline_ok || !ticks_disjoint || !marks.ink.shift_untouched_bytes(desc) {
                reset.push(owner);
                continue;
            }
            if !marks.lines.is_empty() {
                let mut shifted = BTreeMap::new();
                let mut cursor = desc.map_cursor();
                for (at, mut set) in std::mem::take(&mut marks.lines) {
                    let mapped_at = cursor.map_pos(at, MapAssoc::After);
                    let mapped_line = self.rope.byte_to_line(mapped_at);
                    let line_start = self.rope.line_start_byte(mapped_line).unwrap_or(0);
                    let delta = mapped_at as isize - at as isize;
                    set.shift_bytes(delta);
                    shifted.insert(line_start, set);
                }
                marks.lines = shifted;
            }
            if !same_lines && !marks.ticks.is_empty() {
                let mut shifted_ticks = BTreeSet::new();
                let mut run_idx = 0usize;
                let mut delta = 0isize;
                for (line, id) in std::mem::take(&mut marks.ticks) {
                    while let Some((o, n)) = runs.get(run_idx) {
                        if o.end <= line {
                            delta += n.len() as isize - o.len() as isize;
                            run_idx += 1;
                        } else {
                            break;
                        }
                    }
                    shifted_ticks.insert((line.wrapping_add_signed(delta), id));
                }
                marks.ticks = shifted_ticks;
                shifted_tick_owners.insert(owner);
            }
        }
        if !shifted_tick_owners.is_empty()
            && let Some(runs) = runs.as_deref()
        {
            self.frame
                .owner_overview
                .publish(&mut self.ide.pending_ticks);
            self.frame
                .owner_overview
                .remap_owners_lines(&shifted_tick_owners, runs);
        }
        for owner in reset {
            self.ide.reset_owners.insert(owner);
            if let Some(marks) = self.ide.incremental.remove(&owner) {
                for (line, id) in marks.ticks {
                    self.ide.pending_ticks.insert((line, owner, id), None);
                }
                for at in marks.lines.into_keys() {
                    let old_line = old.byte_to_line(at);
                    retired.insert(old_line);
                    peer_notifications.push((owner, old_line));
                }
            }
        }
        if !peer_notifications.is_empty() && !self.ide.incremental.is_empty() {
            let new_rope = self.rope.clone();
            let mut map = bands::line_mapper(old, &new_rope, desc, endings);
            peer_notifications.sort_unstable_by_key(|&(_, line)| line);
            peer_notifications.dedup();
            for (owner, old_line) in peer_notifications {
                let mapped = map(old_line).line;
                self.notify_inline_peers(owner, mapped);
            }
        }
        if self.ide.incremental.is_empty() {
            self.ide.pending_ticks.clear();
            self.frame.owner_overview = Default::default();
        }
        retired
    }
}

// The slice API is materialized only for readers that request every marker.
// Painting uses the sparse line index and one projected entry per occupied pixel.
type MarkerKey = (usize, BlockOwnerId, u64);
#[derive(Default)]
pub(crate) struct OwnerOverview {
    by_line: BTreeMap<MarkerKey, OverviewMarker>,
    published: std::sync::OnceLock<Vec<OverviewMarker>>,
    geometry: Option<(Rect, usize)>,
    pixels: BTreeMap<i32, MarkerKey>,
    changed: Vec<MarkerKey>,
    #[cfg(test)]
    rescan_visits: usize,
}
impl OwnerOverview {
    pub(crate) fn has_owner(&self, owner: BlockOwnerId) -> bool {
        self.by_line.keys().any(|&(_, o, _)| o == owner)
    }
    pub(crate) fn markers<'a>(&'a self, base: &'a [OverviewMarker]) -> &'a [OverviewMarker] {
        if self.by_line.is_empty() {
            return base;
        }
        self.published.get_or_init(|| {
            let mut result = Vec::with_capacity(base.len() + self.by_line.len());
            let mut next = base.iter().copied().peekable();
            for &marker in self.by_line.values() {
                while let Some(m) = next.next_if(|m| m.line <= marker.line) {
                    result.push(m);
                }
                result.push(marker);
            }
            result.extend(next);
            result
        })
    }
    pub(super) fn invalidate_slice(&mut self) {
        self.published.take();
    }
    pub(super) fn remap_owners_lines(
        &mut self,
        owners: &BTreeSet<BlockOwnerId>,
        runs: &[(Range<usize>, Range<usize>)],
    ) {
        if self.by_line.is_empty() || owners.is_empty() {
            return;
        }
        self.invalidate_slice();
        let mut next = BTreeMap::new();
        let mut run_idx = 0usize;
        let mut delta = 0isize;
        for ((line, key_owner, id), mut marker) in std::mem::take(&mut self.by_line) {
            if owners.contains(&key_owner) {
                while let Some((o, n)) = runs.get(run_idx) {
                    if o.end <= line {
                        delta += n.len() as isize - o.len() as isize;
                        run_idx += 1;
                    } else {
                        break;
                    }
                }
                let mapped = line.wrapping_add_signed(delta);
                marker.line = mapped;
                next.insert((mapped, key_owner, id), marker);
            } else {
                next.insert((line, key_owner, id), marker);
            }
        }
        self.by_line = next;
        self.geometry = None;
        self.pixels.clear();
        self.changed.clear();
    }
    pub(super) fn publish(&mut self, pending: &mut BTreeMap<MarkerKey, Option<OverviewMarker>>) {
        if pending.is_empty() {
            return;
        }
        self.invalidate_slice();
        for (key, marker) in std::mem::take(pending) {
            if let Some(marker) = marker {
                self.by_line.insert(key, marker);
            } else {
                self.by_line.remove(&key);
            }
            if self.geometry.is_some() {
                self.changed.push(key);
            }
        }
        // Bound deferred changes even if the standalone ruler stops painting.
        if self.changed.len() > self.by_line.len() {
            self.geometry = None;
            self.changed.clear();
            self.pixels.clear();
        }
    }
    pub(crate) fn paint(
        &mut self,
        metrics: MinimapMetrics,
        lines: usize,
        out: &mut Vec<(Rect, fret_render::Color)>,
    ) {
        let ruler = metrics.ruler_rect;
        if ruler.width < 2. || ruler.height <= 0. {
            return;
        }
        let pixel = |line| metrics.y_for_doc_line(line, lines).round() as i32;
        if self.geometry != Some((ruler, lines)) {
            self.geometry = Some((ruler, lines));
            self.pixels.clear();
            #[cfg(test)]
            {
                self.rescan_visits += self.by_line.len();
            }
            for &key in self.by_line.keys() {
                self.pixels.entry(pixel(key.0)).or_insert(key);
            }
        } else {
            for &key in &self.changed {
                let y = pixel(key.0);
                if self.pixels.get(&y).is_some_and(|first| *first < key) {
                    continue;
                }
                // A removed first marker exposes its successor in the same pixel.
                if let Some((&next, _)) = self
                    .by_line
                    .range(key..)
                    .next()
                    .filter(|(next, _)| pixel(next.0) == y)
                {
                    self.pixels.insert(y, next);
                } else {
                    self.pixels.remove(&y);
                }
            }
        }
        self.changed.clear();
        let w = (ruler.width * 0.5).max(2.);
        for key in self.pixels.values() {
            if let Some(color) = self.by_line[key].color() {
                out.push((
                    Rect::new(
                        ruler.x + ruler.width - w,
                        metrics.y_for_doc_line(key.0, lines),
                        w,
                        2.5,
                    ),
                    color,
                ));
            }
        }
    }
}
impl EditorView {
    /// Publish or remove one revision-local information tick at a stable line and owner key.
    pub fn set_owner_overview_tick(
        &mut self,
        owner: BlockOwnerId,
        id: u64,
        line: usize,
        color: Option<fret_render::Color>,
    ) {
        let marker =
            color.map(|c| OverviewMarker::new(line, DiagnosticSeverity::Info).with_color(c));
        let marks = self.ide.incremental.entry(owner).or_default();
        if marker.is_some() {
            marks.ticks.insert((line, id));
        } else {
            marks.ticks.remove(&(line, id));
        }
        self.ide.pending_ticks.insert((line, owner, id), marker);
        self.needs_layout = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_ranges_seek_by_prefix_and_only_scan_local_endpoints() {
        let mut ink = SourceCoverage::default();
        for i in 0..4096 {
            ink.update(i..8191 - i, true);
        }
        assert_eq!(ink.edge_count, 8192);
        assert_eq!(ink.count(4095), 4096);
        ink.update(0..8191, false);
        assert_eq!(ink.edge_count, 8190);
        assert_eq!(ink.count(4095), 4095);
        assert_eq!(
            ink.intervals(4092..4100).collect::<Vec<_>>(),
            vec![4092..4100]
        );
        assert!(ink.visits.get() <= 16 + 8);
        assert_eq!(ink.intervals(0..8191).collect::<Vec<_>>(), vec![1..8190]);
    }

    #[test]
    fn hidden_embedded_ruler_preserves_standalone_pixels_on_scroll() {
        let mut view = EditorView::from_text(&"a\n".repeat(3000));
        view.set_config(EditorViewConfig::default().with(|c| c.show_minimap = false));
        let owner = view.fresh_band_owner();
        for i in 0..3000 {
            view.set_owner_overview_tick(owner, i as u64, i, Some(fret_render::Color::WHITE));
        }
        while view.advance_background_work(StepBudget::UNLIMITED) {}
        let mut list = DrawList::new();
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let mut cycle = || {
            for y in [0., 24., 48., 96., 12.] {
                list.clear();
                view.set_scroll(0., y);
                view.prepare_frame(Rect::new(0., 0., 600., 280.), &mut cache);
                view.paint_minimap(Rect::new(600., 0., 80., 280.), 1., &mut list);
                assert_eq!(view.frame.owner_overview.rescan_visits, 3000);
                assert!(!view.frame.owner_overview.pixels.is_empty());
            }
        };
        cycle();
        cycle();
        assert_eq!(allocation_counter::measure(cycle).bytes_total, 0);
    }

    #[test]
    fn overlapping_ink_retires_without_exposing_covered_bytes() {
        let mut ink = SourceCoverage::default();
        for r in [0..5, 3..8, 8..12, 3..8] {
            ink.update(r, true);
        }
        assert_eq!(ink.intervals(1..11).collect::<Vec<_>>(), vec![1..11]);
        ink.update(3..8, false);
        assert_eq!(ink.intervals(0..12).collect::<Vec<_>>(), vec![0..12]);
        ink.update(3..8, false);
        assert_eq!(ink.intervals(0..12).collect::<Vec<_>>(), [0..5, 8..12]);
        ink.update(0..5, false);
        ink.update(8..12, false);
        assert!(ink.is_empty() && ink.prefix.is_empty());
    }

    #[test]
    fn removing_the_first_marker_exposes_its_pixel_neighbor() {
        let mut view = EditorView::from_text(&"a\n".repeat(1000));
        let owner = view.fresh_band_owner();
        let colors = [
            fret_render::Color::from_srgb8(15, 213, 21, 255),
            fret_render::Color::from_srgb8(224, 55, 75, 255),
        ];
        for (i, &color) in colors.iter().enumerate() {
            view.set_owner_overview_tick(owner, i as u64, 100 + i, Some(color));
        }
        let mut list = DrawList::new();
        for (i, &color) in colors.iter().enumerate() {
            list.clear();
            view.paint_minimap(Rect::new(0., 0., 80., 100.), 1., &mut list);
            let ticks: Vec<_> = list
                .commands()
                .iter()
                .filter_map(|cmd| match cmd {
                    fret_render::DrawCmd::SdfQuad { fill, .. } if colors.contains(fill) => {
                        Some(*fill)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(ticks, [color]);
            assert_eq!(view.snapshot().overview_markers().len(), 2 - i);
            view.set_owner_overview_tick(owner, i as u64, 100 + i, None);
        }
        list.clear();
        view.paint_minimap(Rect::new(0., 0., 80., 100.), 1., &mut list);
        assert!(view.snapshot().overview_markers().is_empty());
    }

    #[test]
    fn source_coverage_shifts_disjoint_bytes_and_lines_without_allocating() {
        let mut bytes = SourceCoverage::default();
        for i in 0..1000 {
            let at = 10_000 + i * 20;
            bytes.update(at..at + 10, true);
        }
        let desc =
            ChangeDesc::from_edits(40_000, [fret_editor_core::ChangeSpec::insert(500, 7)]).unwrap();
        let alloc = allocation_counter::measure(|| assert!(bytes.shift_untouched_bytes(&desc)));
        assert_eq!(alloc.bytes_total, 0);
        assert_eq!(
            bytes.intervals(10_000..10_040).collect::<Vec<_>>(),
            [10_007..10_017, 10_027..10_037]
        );

        // Multi-edit disjoint shift must also allocate 0 heap bytes.
        let multi = ChangeDesc::from_edits(
            40_007,
            [
                fret_editor_core::ChangeSpec::insert(100, 3),
                fret_editor_core::ChangeSpec::insert(500, 5),
                fret_editor_core::ChangeSpec::replace(1_000, 1_004, 2),
            ],
        )
        .unwrap();
        let alloc = allocation_counter::measure(|| assert!(bytes.shift_untouched_bytes(&multi)));
        assert_eq!(alloc.bytes_total, 0);
        assert_eq!(
            bytes.intervals(10_000..10_050).collect::<Vec<_>>(),
            [10_013..10_023, 10_033..10_043]
        );

        // Touching or overlapping edit must refuse to shift and leave state intact.
        let touch =
            ChangeDesc::from_edits(40_013, [fret_editor_core::ChangeSpec::insert(10_023, 1)])
                .unwrap();
        assert!(!bytes.shift_untouched_bytes(&touch));
        assert_eq!(
            bytes.intervals(10_000..10_050).collect::<Vec<_>>(),
            [10_013..10_023, 10_033..10_043]
        );

        // Line-range shift leaves intervals ending at o.start intact and shifts intervals >= o.end.
        let mut lines = SourceCoverage::default();
        lines.update(4..5, true);
        lines.update(6..8, true);
        assert!(!lines.intersects_lines(&(5..6)));
        assert!(lines.intersects_lines(&(4..6)));
        assert!(lines.intersects_lines(&(5..7)));
        assert!(lines.shift_untouched_lines(&[(5..6, 5..8)]));
        assert_eq!(lines.intervals(0..20).collect::<Vec<_>>(), [4..5, 8..10]);

        // Empty old or new line runs (e.g. keep_whole=true boundary insert/delete) refuse to corrupt endpoints.
        let mut boundary = SourceCoverage::default();
        boundary.update(0..1, true);
        assert!(!boundary.shift_untouched_lines(&[(1..1, 1..2)]));
        assert!(boundary.intervals(0..5).eq(std::iter::once(0..1)));
        boundary.update(2..3, true);
        assert!(!boundary.shift_untouched_lines(&[(1..2, 1..1)]));
        assert_eq!(boundary.intervals(0..5).collect::<Vec<_>>(), [0..1, 2..3]);
    }

    #[test]
    fn trailing_empty_line_inline_mark_handles_untouched_shift_and_eof_touch() {
        let mut view = EditorView::from_text("ab\n");
        let owner = view.fresh_band_owner();
        let peer = view.fresh_band_owner();
        let make_points = |at: usize| {
            let mut points = RangeSetBuilder::new();
            let mut mark = Decoration::default();
            mark.label = Some("tail".into());
            let mut metric = MetricStyle::default();
            metric.inline_width = Some(10.);
            metric.inline_id = Some(42);
            mark.metrics = Some(metric);
            points.add_point(at, mark);
            points.build()
        };
        view.set_owner_inline_line(owner, 1, make_points(3), false);
        assert_eq!(view.owner_inline_usage(1, peer).count(), 1);

        // 1) Untouched same-line edit on line 0 shifts the trailing empty line key from 3 -> 4.
        view.set_selection(SelectionSet::caret(0));
        assert!(
            view.insert_text("!", fret_core::text::BeforeInputKind::InsertText, 1)
                .unwrap()
        );
        assert!(!view.take_owner_marks_reset(owner));
        assert_eq!(view.owner_inline_usage(1, peer).count(), 1);

        // Replacing line 1 clears the shifted key cleanly with zero orphans.
        view.set_owner_inline_line(owner, 1, RangeSet::default(), false);
        assert_eq!(view.owner_inline_usage(1, peer).count(), 0);

        // 2) Re-install on trailing empty line (byte 4), then insert directly at EOF (byte 4):
        //    touched trailing empty line must reset cleanly rather than drifting to key 5.
        view.set_owner_inline_line(owner, 1, make_points(4), false);
        assert_eq!(view.owner_inline_usage(1, peer).count(), 1);
        view.set_selection(SelectionSet::caret(4));
        assert!(
            view.insert_text("x", fret_core::text::BeforeInputKind::InsertText, 2)
                .unwrap()
        );
        assert!(view.take_owner_marks_reset(owner));
        assert_eq!(view.owner_inline_usage(1, peer).count(), 0);
    }

    #[test]
    fn transform_map_inline_boxes_exposes_ownerless_custom_and_default_ids_across_cache_reuse() {
        let mut view = EditorView::from_text("hello world");
        let mut diag = RangeSetBuilder::new();
        let mut custom = Decoration::default();
        let mut custom_metric = MetricStyle::default();
        custom_metric.inline_width = Some(18.);
        custom_metric.inline_id = Some(42);
        custom.metrics = Some(custom_metric);
        diag.add_point(5, custom);

        let mut default_id = Decoration::default();
        let mut default_metric = MetricStyle::default();
        default_metric.inline_width = Some(14.);
        default_id.metrics = Some(default_metric);
        diag.add_point(7, default_id);
        view.set_diagnostics(diag.build(), Vec::new());

        let owner = view.fresh_band_owner();
        let mut owned = RangeSetBuilder::new();
        let mut owned_mark = Decoration::default();
        let mut owned_metric = MetricStyle::default();
        owned_metric.inline_width = Some(20.);
        owned_metric.inline_id = Some(99);
        owned_mark.metrics = Some(owned_metric);
        owned.add_point(9, owned_mark);
        view.set_owner_decorations(owner, owned.build());

        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 500., 200.);
        for pass in 0..2 {
            view.prepare_frame(bounds, &mut cache);
            let (_, map, paragraph, _) = view
                .snapshot()
                .display_map()
                .paragraphs()
                .next()
                .expect("visible line 0");
            let mut all = Vec::new();
            map.inline_boxes(paragraph, |box_owner, id, rect| {
                assert!(
                    rect.width > 0.,
                    "pass {pass} box {id} must have positive width"
                );
                all.push((box_owner, id));
            });
            assert_eq!(
                all,
                vec![(None, 42), (None, 7), (Some(owner), 99)],
                "pass {pass} must preserve ownerless custom ID, default source-byte ID, and owned ID"
            );
            let mut filtered = Vec::new();
            map.inline_boxes_for_owner(owner, paragraph, |id, _| filtered.push(id));
            assert_eq!(filtered, vec![99]);
        }
    }
}
