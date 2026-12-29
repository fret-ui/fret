use super::*;
use fret_core::text::{ParagraphShapeRequest, ShapedParagraph, TextStyle};
use fret_editor_diff::{InlineCacheStats, IntraLineKind};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Range,
};

/// Shared dark and light review palettes, resolved from the editor by default.
pub type GhostDiffTheme = fret_editor_diff::DiffTheme;
/// Host intent. Only the host submits a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GhostDiffAction {
    /// Submit one ready proposal.
    Accept(AiHunkId),
    /// Dismiss one proposal.
    Reject(AiHunkId),
    /// Submit the session atomically.
    AcceptAll,
    /// Dismiss all unsubmitted proposals.
    RejectAll,
}
const HEADER: f32 = 30.;
const MAX_INLINE_DISPLAY_BYTES: usize = 256;
const MAX_INLINE_EXPANDED_COLS: usize = 512;
const MAX_ROW_BYTES: usize = 2048;

const MAX_LINE_INLINE_BYTES: usize = 1024;
const MAX_LINE_INLINE_COLS: usize = 1024;
const MAX_LINE_INLINE_BOXES: usize = 32;

#[derive(Default, Clone, Copy)]
struct InlineCost {
    bytes: usize,
    columns: usize,
    boxes: usize,
}
impl InlineCost {
    fn label(text: &str, tab: usize) -> Option<Self> {
        if text.len() > MAX_INLINE_DISPLAY_BYTES || text.contains(['\r', '\n']) {
            return None;
        }
        // The first tab may follow any source prefix. Subsequent stops are
        // relative to that first aligned column, independent of the prefix.
        let mut columns = 0;
        let mut bytes = text.len();
        let mut stop_origin = None;
        for part in text.split_inclusive('\t') {
            let prefix = part.strip_suffix('\t').unwrap_or(part);
            columns = TransformMap::advance_columns(prefix, columns, tab);
            if prefix.len() != part.len() {
                let origin = *stop_origin.get_or_insert(columns);
                let width = tab - (columns - origin) % tab;
                columns += width;
                bytes += width - 1;
            }
        }
        (columns <= MAX_INLINE_EXPANDED_COLS).then_some(Self {
            bytes,
            columns,
            boxes: 0,
        })
    }
    fn candidate(h: &AiHunk, rope: &Rope, line: usize, tab: usize) -> Option<Self> {
        let status = Badge::of(h.state())?;
        if status == Badge::Conflicted {
            return None;
        }
        let r = h.display_anchor()?;
        // Fast-reject multiline or oversized text before descending the rope.
        Self::label(h.expected_base(), tab)?;
        let mut cost = Self::label(h.replacement(), tab)?;
        let content = rope.line_content_range(line)?;
        if r.end > content.end
            || (!r.is_empty() && r == content)
            || rope.snap_grapheme_floor(r.start) != r.start
            || rope.snap_grapheme_floor(r.end) != r.end
        {
            return None;
        }
        // Account for the gap and the Ready action box, including U+FFFC.
        cost.boxes =
            (usize::from(!h.replacement().is_empty()) + usize::from(status == Badge::Ready)).max(1);
        cost.bytes += cost.boxes * '\u{fffc}'.len_utf8();
        cost.columns += cost.boxes;
        Some(cost)
    }
    fn admit(&mut self, cost: Self) -> bool {
        let next = Self {
            bytes: self.bytes + cost.bytes,
            columns: self.columns + cost.columns,
            boxes: self.boxes + cost.boxes,
        };
        if next.bytes > MAX_LINE_INLINE_BYTES
            || next.columns > MAX_LINE_INLINE_COLS
            || next.boxes > MAX_LINE_INLINE_BOXES
        {
            return false;
        }
        *self = next;
        true
    }
}

fn virtual_row(rope: &Rope, range: Range<usize>, tab: usize) -> (TransformMap, usize) {
    let limit = rope.snap_grapheme_floor(range.end.min(range.start + MAX_ROW_BYTES));
    let mut source = rope.slice(range.start..limit).unwrap().to_cow();
    let mut bytes = 0;
    let mut col = 0;
    let mut end = range.start;
    for (i, cluster) in grapheme_indices(&source) {
        let next = TransformMap::advance_columns(cluster, col, tab);
        bytes += if cluster == "\t" {
            next - col
        } else {
            cluster.len()
        };
        col = next;
        if bytes > MAX_ROW_BYTES {
            break;
        }
        let at = range.start + i + cluster.len();
        if at == range.end || bytes + '…'.len_utf8() <= MAX_ROW_BYTES {
            end = at;
        }
    }
    if end < range.end {
        source.to_mut().truncate(end - range.start);
        source.to_mut().push('…');
    }
    (
        TransformMap::expanded_tabs(&source, range.start, 0, tab).0,
        end,
    )
}
// Count only the appended suffix. A CR at a packet boundary can still become CRLF.
#[derive(Default)]
struct Endings {
    old: [usize; 3],
    new: [usize; 3],
}
impl Endings {
    fn count(counts: &mut [usize; 3], mut cr: bool, text: &str) -> Option<()> {
        for byte in text.bytes() {
            match byte {
                b'\n' if cr => {
                    counts[2] -= 1;
                    counts[1] += 1;
                }
                b'\n' => counts[0] += 1,
                b'\r' => counts[2] += 1,
                _ => return None,
            }
            cr = byte == b'\r';
        }
        Some(())
    }
    fn new(old: &str) -> Option<Self> {
        let mut endings = Self::default();
        Self::count(&mut endings.old, false, old)?;
        Some(endings)
    }
    fn summary(&self) -> Option<String> {
        use std::fmt::Write;
        let mut result = String::new();
        for (sign, counts) in [("−", self.old), ("+", self.new)] {
            for (n, name) in counts.into_iter().zip(["LF", "CRLF", "CR"]) {
                if n > 0 {
                    if !result.is_empty() {
                        result.push_str(" · ");
                    }
                    write!(result, "{sign}{n} {name}").unwrap();
                }
            }
        }
        (!result.is_empty()).then_some(result)
    }
}
fn eol_change(old: &str, new: &str, sealed: bool) -> Option<&'static str> {
    fn ending(s: &str) -> usize {
        if s.ends_with("\r\n") {
            2
        } else if s.ends_with('\n') {
            1
        } else if s.ends_with('\r') {
            3
        } else {
            0
        }
    }
    let (mut a, mut b) = (ending(old), ending(new));
    if a == b {
        // A producer can replace the entire paragraph for an internal EOL
        // conversion. Only inspect interiors once the stream has finished.
        if !sealed {
            return None;
        }
        let split = |s: &str| s.find(['\r', '\n']).unwrap_or(s.len());
        let (mut left, mut right) = (old, new);
        loop {
            let (i, j) = (split(left), split(right));
            if left[..i] != right[..j] || (i == left.len() && j == right.len()) {
                return None;
            }
            let width = |tail: &str| {
                if tail.starts_with("\r\n") {
                    2
                } else {
                    usize::from(!tail.is_empty())
                }
            };
            let (x, y) = (i + width(&left[i..]), j + width(&right[j..]));
            (a, b) = (ending(&left[i..x]), ending(&right[j..y]));
            if a != b {
                break;
            }
            (left, right) = (&left[x..], &right[y..]);
        }
    }
    Some(
        [
            ["", "+LF", "+CRLF", "+CR"],
            ["−LF", "", "LF → CRLF", "LF → CR"],
            ["−CRLF", "CRLF → LF", "", "CRLF → CR"],
            ["−CR", "CR → LF", "CR → CRLF", ""],
        ][a][b],
    )
}
const MAX_ENTRIES: usize = 256;
const MAX_BYTES: usize = 4 << 20;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Badge {
    Streaming,
    Ready,
    Conflicted,
    Pending,
}
impl Badge {
    fn of(state: HunkState) -> Option<Self> {
        match state {
            HunkState::Streaming => Some(Badge::Streaming),
            HunkState::Ready => Some(Badge::Ready),
            HunkState::Conflicted { .. } => Some(Badge::Conflicted),
            HunkState::PendingSettlement { .. } => Some(Badge::Pending),
            _ => None,
        }
    }
}
struct Preview {
    id: AiHunkId,
    line: usize,
    status: Badge,
    pending_cancel: bool,
    source: Rope,
    rows: usize,
    words: Vec<Range<usize>>,
    deleted: Vec<Range<usize>>,
    anchor: Range<usize>,
    inline: bool,
    inline_key: Option<u64>,
    band: Option<BlockBand>,
    endings: Option<Endings>,
    eol: Option<Box<LayerLabel>>,
    width: f32,
    // Sparse deviations from the default height allow a direct seek even
    // when the user jumps far beyond the measured prefix.
    heights: LineExtentIndex,
    next_measure: usize,
}
impl Preview {
    fn actions(&self) -> impl Iterator<Item = (usize, GhostDiffAction)> + use<> {
        [
            GhostDiffAction::Accept(self.id),
            GhostDiffAction::Reject(self.id),
        ]
        .into_iter()
        .enumerate()
        .skip(usize::from(self.pending_cancel))
    }
}
struct Projection {
    owner: BlockOwnerId,
    binding: EditorAttachment,
    last_rope: Rope,
    theme: Option<GhostDiffTheme>,
    inline_theme: GhostDiffTheme,
    dimmed: Rgba8,
    tab: usize,
    key: Option<(u64, AiSessionId, u64)>,
    content_gen: u64,
    previews: BTreeMap<AiHunkId, Preview>,
    band_hunks: BTreeMap<BlockId, AiHunkId>,
    inline_hunks: BTreeMap<u64, AiHunkId>,
    next_inline_key: u64,
    pending_inline_lines: BTreeSet<usize>,
    pending_marks_reset: bool,
    candidates: BTreeMap<(usize, AiHunkId), InlineCost>,
    unmeasured: BTreeSet<AiHunkId>,
    pending_heights: BTreeMap<AiHunkId, f64>,
    admitted: BTreeMap<usize, Vec<AiHunkId>>,
    deleted_lines: SourceCoverage,
    deleted_words: SourceCoverage,
    markers: BTreeMap<AiHunkId, OverviewMarker>,
    #[cfg(test)]
    visits: std::cell::Cell<usize>,
    // Positive finite f32 widths sort in bit order. Removing one owner costs O(log n).
    widths: BTreeSet<(u32, AiHunkId)>,
    published_width: f32,
    actions: Actions<GhostDiffAction>,
    stats: InlineCacheStats,
}
type Link = Weak<RefCell<Projection>>;
/// Removable review projection. Drop releases the model immediately and retires registrations at next layout.
#[must_use]
pub struct GhostDiffSession {
    data: Rc<RefCell<Projection>>,
    underlay: LayerHandle,
    overlay: LayerHandle,
}
impl std::fmt::Debug for GhostDiffSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GhostDiffSession")
            .field("owner", &self.owner())
            .finish_non_exhaustive()
    }
}
impl GhostDiffSession {
    /// Attach empty layers to one parent.
    pub fn attach(view: &mut EditorView) -> Self {
        Self::attach_with_theme(view, None)
    }
    /// Supply explicit review colors or follow the parent.
    pub fn attach_with_theme(
        view: &mut EditorView,
        theme: impl Into<Option<GhostDiffTheme>>,
    ) -> Self {
        let owner = view.fresh_band_owner();
        let data = Rc::new(RefCell::new(Projection {
            owner,
            binding: view.attachment(),
            last_rope: view.rope().clone(),
            theme: theme.into(),
            dimmed: palette_color(view.theme().foreground.modulate_alpha(0.75)),
            inline_theme: GhostDiffTheme::for_background(view.theme().background),
            tab: view.config().tab_width.clamp(1, 16),
            key: None,
            content_gen: 0,
            previews: BTreeMap::new(),
            band_hunks: BTreeMap::new(),
            inline_hunks: BTreeMap::new(),
            next_inline_key: 1,
            pending_inline_lines: BTreeSet::new(),
            pending_marks_reset: false,
            candidates: BTreeMap::new(),
            unmeasured: BTreeSet::new(),
            pending_heights: BTreeMap::new(),
            admitted: BTreeMap::new(),
            deleted_lines: SourceCoverage::default(),
            deleted_words: SourceCoverage::default(),
            markers: BTreeMap::new(),
            #[cfg(test)]
            visits: Default::default(),
            widths: BTreeSet::new(),
            published_width: 0.,
            actions: Actions::new(),
            stats: Default::default(),
        }));
        let link = Rc::downgrade(&data);
        let underlay = view.add_layer(Marks(link.clone()));
        let overlay = view.add_layer(Overlay {
            link,
            owner,
            labels: [
                "Streaming…",
                "Ready",
                "Conflicted",
                "Awaiting approval",
                "Accept",
                "Reject",
            ]
            .map(LayerLabel::new),
            cache: Default::default(),
        });
        Self {
            data,
            underlay,
            overlay,
        }
    }
    /// Reservation namespace.
    pub fn owner(&self) -> BlockOwnerId {
        self.data.borrow().owner
    }
    /// Current LRU counters and pinned visible rows.
    pub fn cache_stats(&self) -> InlineCacheStats {
        self.data.borrow().stats
    }
    /// Decode only the latest publication from this attachment.
    pub fn resolve_hit(&self, hit: &OverlayHitRegion) -> Option<GhostDiffAction> {
        self.data.borrow().actions.resolve(hit, self.overlay)
    }
    /// Publish a reconciled session. Unchanged scroll frames reuse all indices.
    pub fn sync(
        &mut self,
        session: &AiEditSession,
        view: &mut EditorView,
        _cache: &mut TextLayoutCache,
    ) -> Result<(), AiError> {
        if !self.data.borrow().binding.owns(view)
            || !view.has_layer(self.overlay)
            || view.document_key() != session.document_key()
            || self.data.borrow().binding.store_id() != Some(session.store_id())
        {
            return Err(AiError::WrongDocument);
        }
        view.synchronize();
        let binding = view.attachment();
        if !binding.is_current() {
            return Err(AiError::WrongDocument);
        }
        let mut data = self.data.borrow_mut();
        let key = Some((session.instance_id(), session.id(), session.generation()));
        let palette = data
            .theme
            .unwrap_or_else(|| GhostDiffTheme::for_background(view.theme().background));
        let tab = view.config().tab_width.clamp(1, 16);
        let tab_changed = data.tab != tab;
        let dimmed = palette_color(view.theme().foreground.modulate_alpha(0.75));
        let recolor =
            (data.inline_theme != palette || data.dimmed != dimmed) && !data.previews.is_empty();
        // Capture view notifications into pending fields so a BandRejected error
        // preserves them across retries without losing external inline changes.
        let taken_affected = view.take_owner_inline_changes(data.owner);
        data.pending_inline_lines.extend(taken_affected);
        if view.take_owner_marks_reset(data.owner) {
            data.pending_marks_reset = true;
        }
        let mut affected = data.pending_inline_lines.clone();
        let marks_reset = data.pending_marks_reset;
        if affected.is_empty()
            && !marks_reset
            && data.binding.matches(view)
            && data.key == key
            && !recolor
            && !tab_changed
        {
            data.tab = tab;
            data.dimmed = dimmed;
            data.inline_theme = palette;
            return Ok(());
        }
        let same_session = data.key.is_some_and(|(instance, id, _)| {
            instance == session.instance_id() && id == session.id()
        });

        // Phase 1: Pure read-only planning & band admission validation.
        // ZERO retained projection or EditorView state is mutated until every
        // fallible base/band check succeeds.
        let shift_plan = (same_session
            && !tab_changed
            && !recolor
            && !marks_reset
            && !data.binding.matches(view))
        .then(|| data.plan_shift_revision(session, view))
        .flatten();
        let shifted = shift_plan.is_some();
        let rebuild = !same_session
            || tab_changed
            || recolor
            || marks_reset
            || (!data.binding.matches(view) && !shifted);
        if rebuild
            && let Some(h) = session.hunks().find(|h| {
                Badge::of(h.state()).is_some()
                    && h.display_anchor().is_some()
                    && h.display_base() != (view.revision(), view.rope().id())
            })
        {
            return Err(AiError::UnavailableBase(h.display_base().0));
        }
        let mut decisions = BTreeMap::new();
        let mut rebuild_candidates = BTreeMap::new();
        let mut removed_candidates = BTreeSet::new();
        let mut added_candidates = BTreeMap::new();
        let mut record_candidate = |h: &AiHunk| {
            let id = h.id();
            decisions.insert(id, false);
            if !rebuild
                && let Some(p) = data.previews.get(&id)
                && (data.candidates.contains_key(&(p.line, id)) || p.inline)
            {
                removed_candidates.insert((p.line, id));
                affected.insert(p.line);
            }
            if let Some(r) = h.display_anchor() {
                let line = view.rope().byte_to_line(r.start);
                if let Some(cost) = InlineCost::candidate(h, view.rope(), line, tab) {
                    affected.insert(line);
                    if rebuild {
                        rebuild_candidates.insert((line, id), cost);
                    } else {
                        added_candidates.insert((line, id), cost);
                    }
                }
            }
        };
        if rebuild {
            for h in session.hunks() {
                record_candidate(h);
            }
        } else if shifted {
            for h in session.content_changed_since(data.content_gen) {
                record_candidate(h);
            }
        } else {
            for h in session.changed_since(data.key.unwrap().2) {
                record_candidate(h);
            }
        }
        let mut planned_admitted: BTreeMap<usize, Vec<AiHunkId>> = BTreeMap::new();
        let mut planned_lines: Vec<(usize, bool)> = Vec::new();
        for &line in &affected {
            let mut budget = InlineCost::default();
            for mark in view.owner_inline_usage(line, data.owner) {
                if let Some(text) = mark.label.as_deref() {
                    let Some(label) = InlineCost::label(text, tab) else {
                        budget.bytes = MAX_LINE_INLINE_BYTES;
                        break;
                    };
                    budget.bytes += label.bytes;
                    budget.columns += label.columns;
                }
                if mark.metrics.as_ref().and_then(|m| m.inline_width).is_some() {
                    budget.boxes += 1;
                    budget.bytes += '\u{fffc}'.len_utf8();
                    budget.columns += 1;
                }
            }
            let empty_old: &[AiHunkId] = &[];
            let old = if rebuild {
                empty_old
            } else {
                data.admitted.get(&line).map_or(empty_old, Vec::as_slice)
            };
            let mut admitted = Vec::new();
            let mut waiting = false;
            let mut consider = |id: AiHunkId, cost: InlineCost| -> bool {
                #[cfg(test)]
                data.visits.set(data.visits.get() + 1);
                if !budget.admit(cost) {
                    waiting = true;
                    return false;
                }
                admitted.push(id);
                if decisions.contains_key(&id) || old.binary_search(&id).is_err() {
                    decisions.insert(id, true);
                }
                true
            };
            if rebuild {
                for (&(_, id), &cost) in
                    rebuild_candidates.range((line, AiHunkId(0))..=(line, AiHunkId(u64::MAX)))
                {
                    if !consider(id, cost) {
                        break;
                    }
                }
            } else {
                let mut existing = data
                    .candidates
                    .range((line, AiHunkId(0))..=(line, AiHunkId(u64::MAX)))
                    .filter(|&(k, _)| {
                        !removed_candidates.contains(k) && !added_candidates.contains_key(k)
                    })
                    .peekable();
                let mut added = added_candidates
                    .range((line, AiHunkId(0))..=(line, AiHunkId(u64::MAX)))
                    .peekable();
                loop {
                    let next = match (existing.peek(), added.peek()) {
                        (Some(&(&(_, a), &ca)), Some(&(&(_, b), &cb))) => {
                            if a <= b {
                                existing.next();
                                Some((a, ca))
                            } else {
                                added.next();
                                Some((b, cb))
                            }
                        }
                        (Some(_), None) => existing.next().map(|(&(_, id), &c)| (id, c)),
                        (None, Some(_)) => added.next().map(|(&(_, id), &c)| (id, c)),
                        (None, None) => None,
                    };
                    let Some((id, cost)) = next else {
                        break;
                    };
                    if !consider(id, cost) {
                        break;
                    }
                }
            }
            for &id in old {
                if admitted.binary_search(&id).is_err() {
                    decisions.insert(id, false);
                }
            }
            planned_admitted.insert(line, admitted);
            planned_lines.push((line, waiting));
        }

        // Precompute and atomically commit ALL block band changes before mutating any state.
        let mut planned_bands: BTreeMap<AiHunkId, BlockBand> = BTreeMap::new();
        let mut removed_band_ids: Vec<BlockId> = Vec::new();
        let mut upsert_bands: Vec<BlockBand> = Vec::new();
        for (&id, &inline) in &decisions {
            let h = &session.hunks[&id];
            if Badge::of(h.state()).is_none() || h.display_anchor().is_none() || inline {
                if !rebuild && let Some(band) = data.previews.get(&id).and_then(|p| p.band) {
                    removed_band_ids.push(band.id());
                }
                continue;
            }
            if let Some(band) = data.plan_band(view, h, rebuild, same_session)? {
                planned_bands.insert(id, band);
                upsert_bands.push(band);
            }
        }
        if rebuild {
            if !view.replace_owner_bands(data.owner, upsert_bands) {
                return Err(AiError::BandRejected);
            }
        } else if (!removed_band_ids.is_empty() || !upsert_bands.is_empty())
            && !view.modify_owner_bands(data.owner, &removed_band_ids, &upsert_bands)
        {
            return Err(AiError::BandRejected);
        }

        // Phase 2: Infallible commit. All fallible checks and band updates succeeded above.
        data.tab = tab;
        data.dimmed = dimmed;
        data.inline_theme = palette;
        if let Some(plan) = shift_plan {
            data.apply_shift_revision(&plan);
        }
        if rebuild {
            if !same_session {
                data.previews.clear();
            }
            data.band_hunks.clear();
            data.inline_hunks.clear();
            view.clear_owner_decorations(data.owner);
            data.admitted.clear();
            data.markers.clear();
            data.deleted_lines = SourceCoverage::default();
            data.deleted_words = SourceCoverage::default();
            data.widths.clear();
            data.candidates = rebuild_candidates;
            data.unmeasured.clear();
            data.pending_heights.clear();
        } else {
            for k in removed_candidates {
                data.candidates.remove(&k);
            }
            data.candidates.extend(added_candidates);
        }
        for (line, admitted) in planned_admitted {
            if admitted.is_empty() {
                data.admitted.remove(&line);
            } else {
                data.admitted.insert(line, admitted);
            }
        }
        for (id, inline) in decisions {
            data.commit_update(
                view,
                &session.hunks[&id],
                inline,
                planned_bands.get(&id).copied(),
                rebuild,
            );
        }
        for (line, waiting) in planned_lines {
            let mut points = RangeSetBuilder::new();
            for id in data.admitted.get(&line).into_iter().flatten() {
                let Some(inline_key) = data.previews.get(id).and_then(|p| p.inline_key) else {
                    continue;
                };
                let h = &session.hunks[id];
                let at = h.display_anchor().unwrap().end;
                if !h.replacement().is_empty() {
                    let mut gap = Decoration::default();
                    let mut metric = MetricStyle::default();
                    metric.inline_width = Some(5.);
                    metric.inline_id = Some(0);
                    gap.metrics = Some(metric);
                    points.add_point(at, gap);
                }
                let mut label = Decoration::syntax(palette_color(data.inline_theme.accept.text));
                label.label = Some(h.replacement().into());
                let mut metric = MetricStyle::default();
                metric.inline_id = Some(inline_key);
                if h.state() == HunkState::Ready {
                    metric.inline_width = Some(132.);
                }
                label.metrics = Some(metric);
                points.add_point(at, label);
            }
            view.set_owner_inline_line(data.owner, line, points.build(), waiting);
        }
        data.pending_inline_lines.clear();
        data.pending_marks_reset = false;
        let width = data.max_width(view.config().word_wrap);
        if width != data.published_width && view.set_owner_min_content_width(data.owner, width) {
            data.published_width = width;
        }
        data.key = key;
        data.content_gen = session.content_generation();
        data.binding = binding;
        data.last_rope = view.rope().clone();
        data.actions.clear();

        Ok(())
    }
    /// Immediately remove all registrations from their parent, including after a revision change.
    pub fn detach(&mut self, view: &mut EditorView) -> bool {
        if !self.data.borrow().binding.owns(view) {
            return false;
        }
        let removed = view.remove_layer(self.overlay);
        view.remove_layer(self.underlay);
        let mut d = self.data.borrow_mut();
        d.actions.clear();
        d.previews.clear();
        d.band_hunks.clear();
        d.inline_hunks.clear();
        d.pending_inline_lines.clear();
        d.pending_marks_reset = false;
        d.candidates.clear();
        d.unmeasured.clear();
        d.pending_heights.clear();
        d.admitted.clear();
        d.markers.clear();
        d.deleted_lines = SourceCoverage::default();
        d.deleted_words = SourceCoverage::default();
        d.widths.clear();
        d.stats = Default::default();
        removed
    }
}
struct Marks(Link);
fn rectangles(
    map: &TransformMap,
    p: &ShapedParagraph,
    origin: [f32; 2],
    r: Range<usize>,
    mut draw: impl FnMut(Rect),
) {
    for range in map.source_intervals(r) {
        p.selection_rects(range, |rect| draw(rect.translated(origin)))
    }
}
struct ShiftPlan {
    desc: ChangeDesc,
    runs: Vec<(Range<usize>, Range<usize>)>,
    index: ChangeMapIndex,
    same_lines: bool,
}
impl Projection {
    fn owned_preview(&self, band: BlockBand) -> Option<&Preview> {
        if band.owner() != self.owner {
            return None;
        }
        let id = self.band_hunks.get(&band.id())?;
        self.previews.get(id).filter(|p| {
            !p.inline
                && p.band
                    .is_some_and(|owned| owned.id() == band.id() && owned.owner() == self.owner)
        })
    }
    fn owned_preview_mut(&mut self, band: BlockBand) -> Option<&mut Preview> {
        if band.owner() != self.owner {
            return None;
        }
        let owner = self.owner;
        let id = *self.band_hunks.get(&band.id())?;
        self.previews.get_mut(&id).filter(|p| {
            !p.inline
                && p.band
                    .is_some_and(|owned| owned.id() == band.id() && owned.owner() == owner)
        })
    }
    fn inline_preview(&self, key: u64) -> Option<&Preview> {
        let id = self.inline_hunks.get(&key)?;
        self.previews
            .get(id)
            .filter(|p| p.inline && p.inline_key == Some(key))
    }
    fn plan_shift_revision(&self, session: &AiEditSession, view: &EditorView) -> Option<ShiftPlan> {
        if !session.is_reconciled_to(view.revision(), view.rope().id()) {
            return None;
        }
        let desc = view.compose_changes_since(self.binding.revision(), self.last_rope.id())?;
        let runs = desc.line_runs(&self.last_rope, view.rope(), false)?;
        if runs.iter().any(|(o, n)| o.is_empty() || n.is_empty()) {
            return None;
        }
        let same_lines = runs.iter().all(|(o, n)| o == n);
        if !same_lines && !self.candidates.is_empty() {
            return None;
        }
        for (o, _) in &runs {
            if self
                .candidates
                .range((o.start, AiHunkId(0))..(o.end, AiHunkId(0)))
                .next()
                .is_some()
                || self.deleted_lines.intersects_lines(o)
            {
                return None;
            }
        }
        let index = desc.map_index();
        if index
            .ranges()
            .iter()
            .any(|c| self.deleted_words.intersects_closed(c.old_from, c.old_to))
        {
            return None;
        }
        let touches_line = |line: usize| -> bool {
            let i = runs.partition_point(|(o, _)| o.end <= line);
            runs.get(i).is_some_and(|(o, _)| o.start <= line)
        };
        for p in self.previews.values() {
            if index.touches_range(p.anchor.start, p.anchor.end) || touches_line(p.line) {
                return None;
            }
        }
        let expected_base = (view.revision(), view.rope().id());
        if session.content_changed_since(self.content_gen).any(|h| {
            Badge::of(h.state()).is_some()
                && h.display_anchor().is_some()
                && h.display_base() != expected_base
        }) {
            return None;
        }
        Some(ShiftPlan {
            desc,
            runs,
            index,
            same_lines,
        })
    }
    fn apply_shift_revision(&mut self, plan: &ShiftPlan) {
        let ok_words = self.deleted_words.shift_untouched_bytes(&plan.desc);
        let ok_lines = self.deleted_lines.shift_untouched_lines(&plan.runs);
        debug_assert!(ok_words && ok_lines, "pre-validated shift must succeed");
        let run_deltas: Vec<(usize, isize)> = if plan.same_lines {
            Vec::new()
        } else {
            let mut acc = 0isize;
            plan.runs
                .iter()
                .map(|(o, n)| {
                    acc += n.len() as isize - o.len() as isize;
                    (o.end, acc)
                })
                .collect()
        };
        let shift_line = |line: usize| -> usize {
            let i = run_deltas.partition_point(|&(end, _)| end <= line);
            if i == 0 {
                line
            } else {
                line.wrapping_add_signed(run_deltas[i - 1].1)
            }
        };
        for p in self.previews.values_mut() {
            let start = plan.index.map_pos(p.anchor.start, MapAssoc::After);
            let end = plan.index.map_pos(p.anchor.end, MapAssoc::Before);
            p.anchor = start..end.max(start);
            if !plan.same_lines {
                p.line = shift_line(p.line);
                if let Some(band) = p.band {
                    let placement = match band.placement() {
                        BlockPlacement::BeforeLine(l) => BlockPlacement::BeforeLine(shift_line(l)),
                        BlockPlacement::AfterLine(l) => BlockPlacement::AfterLine(shift_line(l)),
                        other => other,
                    };
                    // Preserve the band's last accepted height in EditorView so pending
                    // wrap-reflow resizes stay pending until the next writable layout pass.
                    p.band =
                        BlockBand::new_exact(band.id(), band.owner(), placement, band.height_f64())
                            .map(|b| b.with_order(band.order()).with_secondary_order(p.id.0));
                }
            }
        }
        if !plan.same_lines {
            for marker in self.markers.values_mut() {
                marker.line = shift_line(marker.line);
            }
        }
    }
    fn plan_band(
        &self,
        view: &EditorView,
        h: &AiHunk,
        rebuilding: bool,
        same_session: bool,
    ) -> Result<Option<BlockBand>, AiError> {
        let (Some(status), Some(r)) = (Badge::of(h.state()), h.display_anchor()) else {
            return Ok(None);
        };
        let id = h.id();
        let previous = if rebuilding && !same_session {
            None
        } else {
            self.previews.get(&id)
        };
        let fresh = previous.is_none();
        let pending_cancel = h.has_pending_cancel();
        let old_inline = previous.is_some_and(|p| p.inline);
        let old_status = previous.map(|p| p.status);
        let old_len = previous.map_or(0, |p| p.source.len_bytes());
        let tail = &h.replacement()[old_len..];
        if !rebuilding
            && previous.is_some_and(|p| {
                p.status == status && !p.inline && p.pending_cancel == pending_cancel
            })
            && tail.is_empty()
        {
            return Ok(None);
        }
        let rope = view.rope();
        let line = rope.byte_to_line(r.start);
        let height = view.viewport().extents().default_line_height();
        let next_source = if tail.is_empty() {
            previous.map(|p| p.source.clone()).unwrap_or_default()
        } else if let Some(d) = h.cached_diff() {
            d.target().clone()
        } else {
            Rope::concat(
                previous.map(|p| p.source.clone()).unwrap_or_default(),
                Rope::from(tail),
            )
        };
        let next_rows = if status == Badge::Conflicted || next_source.is_empty() {
            0
        } else if !tail.is_empty()
            || rebuilding
            || old_inline
            || old_status == Some(Badge::Conflicted)
        {
            next_source.line_count() - usize::from(h.replacement().ends_with(['\r', '\n']))
        } else {
            previous.map_or(0, |p| p.rows)
        };
        let reset_heights = fresh
            || status == Badge::Conflicted
            || old_inline
            || old_status == Some(Badge::Conflicted);
        let next_height = f64::from(HEADER)
            + if reset_heights {
                f64::from(height) * next_rows as f64
            } else {
                previous.map_or(0., |p| p.heights.total_height(next_rows))
            };
        let placement = if status == Badge::Conflicted {
            BlockPlacement::AfterLine(line)
        } else if r.start >= rope.len_bytes() {
            BlockPlacement::DocumentEnd
        } else if r.is_empty() && rope.line_start_byte(line) == Some(r.start) {
            BlockPlacement::BeforeLine(line)
        } else {
            BlockPlacement::AfterLine(rope.byte_to_line(r.end.saturating_sub(1).max(r.start)))
        };
        let band_id = previous
            .and_then(|p| p.band)
            .map(|b| b.id())
            .unwrap_or_else(|| BlockId::new(view.fresh_band_owner().get()));
        let band = BlockBand::new_exact(band_id, self.owner, placement, next_height)
            .ok_or(AiError::BandRejected)?
            .with_order(id.0.min((i32::MAX - 1) as u64) as i32)
            .with_secondary_order(id.0);
        Ok(Some(band))
    }
    fn max_width(&self, wrap: bool) -> f32 {
        if wrap {
            0.
        } else {
            self.widths
                .last()
                .map_or(0., |&(bits, _)| f32::from_bits(bits))
        }
    }
    fn commit_update(
        &mut self,
        view: &mut EditorView,
        h: &AiHunk,
        inline: bool,
        planned_band: Option<BlockBand>,
        rebuilding: bool,
    ) {
        #[cfg(test)]
        self.visits.set(self.visits.get() + 1);
        let id = h.id();
        let (Some(status), Some(r)) = (Badge::of(h.state()), h.display_anchor()) else {
            self.pending_heights.remove(&id);
            if let Some(p) = self.previews.remove(&id) {
                self.unmeasured.remove(&id);
                if let Some(key) = p.inline_key {
                    self.inline_hunks.remove(&key);
                }
                if let Some(band) = p.band {
                    self.band_hunks.remove(&band.id());
                }
                if rebuilding {
                    return;
                }
                self.widths.remove(&(p.width.to_bits(), id));
                self.markers.remove(&id);
                view.set_owner_overview_tick(self.owner, id.0, p.line, None);
                self.cover(view, &p, false);
            }
            return;
        };
        let rope = view.rope();
        let line = rope.byte_to_line(r.start);
        let height = view.viewport().extents().default_line_height();
        let previous = self.previews.get(&id);
        let fresh = previous.is_none();

        let pending_cancel = h.has_pending_cancel();
        let old_inline = previous.is_some_and(|p| p.inline);
        let old_status = previous.map(|p| p.status);
        let old_len = previous.map_or(0, |p| p.source.len_bytes());
        let tail = &h.replacement()[old_len..];
        if !rebuilding
            && previous.is_some_and(|p| {
                p.status == status && p.inline == inline && p.pending_cancel == pending_cancel
            })
            && tail.is_empty()
        {
            // Keep pending_heights intact on content-free metadata updates (for example,
            // out-of-order buffered packets) so read-only wrap resizes still flush offscreen.
            return;
        }

        let next_source = if tail.is_empty() {
            previous.map(|p| p.source.clone()).unwrap_or_default()
        } else if let Some(d) = h.cached_diff() {
            d.target().clone()
        } else {
            Rope::concat(
                previous.map(|p| p.source.clone()).unwrap_or_default(),
                Rope::from(tail),
            )
        };
        let next_rows = if inline || status == Badge::Conflicted || next_source.is_empty() {
            0
        } else if !tail.is_empty()
            || rebuilding
            || old_inline
            || old_status == Some(Badge::Conflicted)
        {
            next_source.line_count() - usize::from(h.replacement().ends_with(['\r', '\n']))
        } else {
            previous.map_or(0, |p| p.rows)
        };

        self.pending_heights.remove(&id);
        let mut p = self.previews.remove(&id).unwrap_or_else(|| Preview {
            id,
            line,
            status,
            pending_cancel,
            source: Rope::default(),
            rows: 0,
            words: Vec::new(),
            deleted: Vec::new(),
            anchor: r.clone(),
            inline,
            inline_key: None,
            band: None,
            endings: Endings::new(h.expected_base()),
            eol: None,
            width: 0.,
            heights: LineExtentIndex::new(height),
            next_measure: 0,
        });
        let old_band = p.band.take();
        if let Some(band) = old_band {
            self.band_hunks.remove(&band.id());
        }
        if rebuilding {
            p.anchor = r.clone();
            p.line = line;
            p.deleted.clear();
            p.words.clear();
            if inline || status == Badge::Conflicted {
                p.width = 0.;
                p.rows = 0;
                p.heights = LineExtentIndex::new(height);
                p.next_measure = 0;
            } else if p.width > 0. {
                self.widths.insert((p.width.to_bits(), id));
            }
        }
        let marker = OverviewMarker::new(line, DiagnosticSeverity::Info).with_color(
            if status == Badge::Conflicted {
                self.inline_theme.conflict
            } else {
                self.inline_theme.inserted
            }
            .gutter,
        );
        let old_marker = self.markers.insert(id, marker);
        if old_marker != Some(marker) {
            view.set_owner_overview_tick(self.owner, id.0, line, marker.color());
        }
        let refresh_ink = fresh || rebuilding || p.inline != inline || p.status != status;
        if refresh_ink && !fresh && !rebuilding {
            self.cover(view, &p, false);
        }
        if !rebuilding {
            p.anchor = r.clone();
            p.line = line;
            if status == Badge::Conflicted {
                if p.width > 0. {
                    self.widths.remove(&(p.width.to_bits(), id));
                }
                p.width = 0.;
                p.rows = 0;
                p.words.clear();
                p.deleted.clear();
                p.heights = LineExtentIndex::new(height);
                p.next_measure = 0;
                self.unmeasured.remove(&id);
            }
        }
        if let Some(d) = h.cached_diff()
            && (fresh
                || rebuilding
                || p.status == Badge::Streaming
                || old_status == Some(Badge::Conflicted))
            && status != Badge::Conflicted
        {
            p.deleted.clear();
            p.words.clear();
            p.deleted.extend(
                d.base_spans()
                    .iter()
                    .filter(|s| s.kind == IntraLineKind::Delete)
                    .map(|s| s.range.clone()),
            );
            p.words.extend(
                d.target_spans()
                    .iter()
                    .filter(|s| s.kind == IntraLineKind::Insert)
                    .map(|s| s.range.clone()),
            );
        }
        p.status = status;
        p.pending_cancel = pending_cancel;
        p.inline = inline;
        if refresh_ink {
            self.cover(view, &p, true);
        }
        if let Some(counts) = p.endings.as_mut() {
            let cr = h.replacement()[..old_len].ends_with('\r');
            if Endings::count(&mut counts.new, cr, tail).is_none() {
                p.endings = None;
            }
        }
        p.eol = if !inline && status != Badge::Conflicted {
            p.endings
                .as_ref()
                .and_then(Endings::summary)
                .map(LayerLabel::new)
                .or_else(|| {
                    eol_change(
                        h.expected_base(),
                        h.replacement(),
                        status != Badge::Streaming,
                    )
                    .map(LayerLabel::new)
                })
                .map(Box::new)
        } else {
            None
        };
        if !tail.is_empty() {
            let first_changed = p.source.line_count() - 1;
            // Keep the previous height as an estimate until the tail is shaped.
            p.next_measure = p.next_measure.min(first_changed);
            p.source = next_source;
        }
        if (!tail.is_empty() || rebuilding || old_inline || old_status == Some(Badge::Conflicted))
            && !inline
            && status != Badge::Conflicted
            && !p.source.is_empty()
        {
            if old_inline || old_status == Some(Badge::Conflicted) {
                p.heights = LineExtentIndex::new(height);
                p.next_measure = 0;
            }
            p.rows = next_rows;
            let longest = p.source.max_line_bytes().min(MAX_ROW_BYTES);
            p.grow_width(id, longest as f32 * height * 0.4, &mut self.widths);
        }
        if inline {
            if !rebuilding && !fresh && !old_inline {
                self.widths.remove(&(p.width.to_bits(), id));
                p.width = 0.;
                p.rows = 0;
                p.heights = LineExtentIndex::new(height);
                p.next_measure = 0;
            }
            let key = *p.inline_key.get_or_insert_with(|| {
                let key = self.next_inline_key;
                self.next_inline_key += 1;
                key
            });
            self.inline_hunks.insert(key, id);
        } else {
            if let Some(key) = p.inline_key.take() {
                self.inline_hunks.remove(&key);
            }
            let band = planned_band.expect("pre-validated non-inline preview always has a band");
            p.band = Some(band);
            self.band_hunks.insert(band.id(), id);
        }
        if view.config().word_wrap && p.next_measure < p.rows {
            self.unmeasured.insert(id);
        } else {
            self.unmeasured.remove(&id);
        }
        self.previews.insert(id, p);
    }
    fn cover(&mut self, view: &mut EditorView, p: &Preview, add: bool) {
        if p.status == Badge::Conflicted || p.anchor.is_empty() {
            return;
        }
        view.update_owner_ink(self.owner, p.anchor.clone(), self.dimmed, add);
        if p.inline {
            self.deleted_words.update(p.anchor.clone(), add);
        } else {
            let last = view.rope().byte_to_line(p.anchor.end - 1);
            self.deleted_lines.update(p.line..last + 1, add);
            for word in &p.deleted {
                self.deleted_words
                    .update(p.anchor.start + word.start..p.anchor.start + word.end, add);
            }
        }
    }
    fn committed(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        let t = GhostDiffTheme::resolve(self.theme, f);
        let code = f.interactive_code_rect();
        ctx.with_clip(code, 0., |ctx| {
            for (line, map, p, origin) in f.display_map().paragraphs() {
                let runs = map.runs();
                let a = runs.first().map_or(0, |r| r.document().start);
                let b = runs.last().map_or(a, |r| r.document().end);
                if self.deleted_lines.count(line) > 0 {
                    if runs
                        .iter()
                        .any(|r| matches!(r.kind(), TransformKind::Ghost | TransformKind::Inlay))
                    {
                        rectangles(map, p, origin, a..b, |r| ctx.fill_rect(r, t.deleted.line));
                    } else {
                        ctx.fill_rect(
                            Rect::new(code.x, origin[1], code.width, p.height()),
                            t.deleted.line,
                        );
                    }
                    ctx.fill_rect(
                        Rect::new(code.x, origin[1], 2., p.height()),
                        t.deleted.gutter,
                    );
                    if a == b {
                        ctx.rounded_rect(
                            Rect::new(
                                origin[0],
                                origin[1] + p.height() * 0.35,
                                10.,
                                p.height() * 0.3,
                            ),
                            2.,
                            t.deleted.word,
                        );
                    }
                }
                for range in self.deleted_words.intervals(a..b) {
                    rectangles(map, p, origin, range, |r| {
                        ctx.rounded_rect(r, 3., t.deleted.word)
                    });
                }
                for run in map.runs() {
                    if run.inline_owner() == Some(self.owner)
                        && let Some((key, label)) = run.inline_label()
                        && self.inline_preview(key).is_some()
                    {
                        p.selection_rects(label, |r| {
                            ctx.rounded_rect(r.translated(origin), 3., t.inserted.word)
                        });
                    }
                }
            }
        });
    }
}
impl EditorLayer for Marks {
    fn is_retired(&self) -> bool {
        self.0.strong_count() == 0
    }
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::LineUnderlay
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        if let Some(data) = self.0.upgrade() {
            let d = data.borrow();
            if d.binding.is_current() {
                d.committed(f, ctx)
            }
        }
    }
}
impl Preview {
    fn reservation(&self) -> Option<BlockBand> {
        let band = self.band?;
        BlockBand::new_exact(band.id(), band.owner(), band.placement(), self.height())
            .map(|b| b.with_order(band.order()).with_secondary_order(self.id.0))
    }
    fn height(&self) -> f64 {
        f64::from(HEADER) + self.heights.total_height(self.rows)
    }
    fn grow_width(&mut self, id: AiHunkId, width: f32, widths: &mut BTreeSet<(u32, AiHunkId)>) {
        if width > self.width {
            widths.remove(&(self.width.to_bits(), id));
            self.width = width;
            widths.insert((width.to_bits(), id));
        }
    }
}
struct Row {
    id: AiHunkId,
    index: usize,
    source_end: usize,
    range: Range<usize>,
    map: TransformMap,
    text: ShapedParagraph,
    charge: usize,
}
#[derive(Default)]
struct Cache {
    instance: Option<u64>,
    style: Option<TextStyle>,
    scale: f32,
    protected: bool,
    tab: usize,
    width: Option<f32>,
    rows: VecDeque<Rc<Row>>,
    prev_visible: Vec<(Rc<Row>, [f32; 2])>,
    visible: Vec<(Rc<Row>, [f32; 2])>,
}
impl Cache {
    fn prepare(
        &mut self,
        frame: &mut LayerPreparation<'_>,
        cache: &mut TextLayoutCache,
        d: &mut Projection,
    ) {
        let f = frame.snapshot();
        let cfg = frame.config();
        let code = f.interactive_code_rect();
        let height = frame.metrics()[1];
        let width = cfg
            .word_wrap
            .then(|| (code.width - cfg.code_padding_left - cfg.code_padding_right).max(32.));
        let instance = d.key.map(|k| k.0);
        if self.instance != instance
            || self.style.as_ref() != Some(frame.style())
            || self.scale != frame.scale()
            || self.protected != frame.is_protected()
            || self.width != width
            || self.tab != cfg.tab_width
            || self
                .rows
                .front()
                .or_else(|| self.visible.first().map(|(row, _)| row))
                .is_some_and(|r| !r.text.is_compatible_with(cache))
        {
            self.instance = instance;
            self.style = Some(frame.style().clone());
            self.scale = frame.scale();
            self.protected = frame.is_protected();
            self.tab = cfg.tab_width;
            self.width = width;
            self.rows.clear();
            self.visible.clear();
            d.widths.clear();
            d.unmeasured.clear();
            d.pending_heights.clear();
            for (&id, p) in &mut d.previews {
                p.heights = LineExtentIndex::new(height);
                p.next_measure = 0;
                p.width = 0.;
                if p.rows > 0 {
                    if cfg.word_wrap {
                        d.unmeasured.insert(id);
                    }
                    // Publish reset estimates even for folded or distant bands.
                    d.pending_heights.insert(id, 0.);
                    p.grow_width(
                        id,
                        p.source.max_line_bytes().min(MAX_ROW_BYTES) as f32 * frame.metrics()[0],
                        &mut d.widths,
                    );
                }
            }
            d.stats.bytes = 0;
        }
        // The visible working set can exceed the LRU budget. Keep its references
        // alive until the next projection has pinned all surviving rows.
        std::mem::swap(&mut self.visible, &mut self.prev_visible);
        self.visible.clear();
        d.stats.pinned_bytes = 0;
        d.stats.pinned_charge = 0;
        let mut bands = f.bands().iter();
        loop {
            // Visible rows are always shaped. Spend any remaining grant on
            // other reservations without scanning settled offscreen bands.
            let band = bands.next();
            let id = if let Some(b) = band {
                let Some(preview) = d.owned_preview(b.band()) else {
                    continue;
                };
                preview.id
            } else if let Some(&id) = d.unmeasured.first() {
                if !d
                    .previews
                    .get(&id)
                    .is_some_and(|p| !p.inline && p.band.is_some())
                {
                    d.unmeasured.remove(&id);
                    continue;
                }
                id
            } else {
                break;
            };
            let Some(preview) = d.previews.get_mut(&id) else {
                continue;
            };
            let top = band.map_or(0., |b| b.top() + f64::from(HEADER));
            let anchor_row = preview
                .heights
                .line_at_offset(f64::from(code.y) - top, preview.rows);
            let before_y = preview.heights.line_offset(anchor_row);
            let mut visible = anchor_row;
            loop {
                let y = (top + preview.heights.line_offset(visible)) as f32;
                let on_screen = band.is_some()
                    && visible < preview.rows
                    && y < code.y + code.height
                    && y + preview.heights.line_height(visible) > code.y;
                let index = if on_screen {
                    visible += 1;
                    visible - 1
                } else if cfg.word_wrap && preview.next_measure < preview.rows {
                    if !frame.take_offscreen_measurement() {
                        if cfg.max_off_viewport_measurements_per_frame > 0 {
                            frame.request_frame();
                        }
                        break;
                    }
                    preview.next_measure
                } else {
                    break;
                };
                let rope = &preview.source;
                let range = rope.line_content_range(index).unwrap();
                // Stream rows are append-only. Once ellipsized, appending
                // bytes cannot change the rendered prefix or its geometry.
                let matches = |r: &Rc<Row>| {
                    r.id == id
                        && r.index == index
                        && (r.source_end == range.end || r.range.end < r.source_end)
                };
                let row = if let Some((row, _)) = self.prev_visible.iter().find(|(r, _)| matches(r))
                {
                    d.stats.hits += 1;
                    row.clone()
                } else if let Some(i) = self.rows.iter().position(matches) {
                    d.stats.hits += 1;
                    let row = self.rows.remove(i).unwrap();
                    d.stats.bytes -= row.charge;
                    row
                } else {
                    // Bound shaping even for a single adversarial virtual line.
                    let (map, end) = virtual_row(rope, range.clone(), self.tab);
                    let display = map.text().unwrap();
                    let charge = 4096 + 256 * (display.len() + map.runs().len());
                    let mut text = ShapedParagraph::default();
                    cache.shape_paragraph(
                        &ParagraphShapeRequest::new(display, frame.style().clone())
                            .with_direction(fret_core::text::TextDirection::Auto)
                            .with_private(frame.is_protected())
                            .with_scale_factor(self.scale)
                            .with_max_width(width),
                        &mut text,
                    );
                    d.stats.misses += 1;
                    Rc::new(Row {
                        id,
                        index,
                        source_end: range.end,
                        range: range.start..end,
                        map,
                        text,
                        charge,
                    })
                };
                if cfg.word_wrap {
                    let measured = row.text.height().max(height);
                    if measured != preview.heights.line_height(index) {
                        preview.heights.set_line_height(index, measured);
                    }
                    if index == preview.next_measure {
                        preview.next_measure += 1;
                    }
                } else {
                    let width = row
                        .text
                        .caret_rect(
                            row.map.text().unwrap().len(),
                            fret_core::text::Affinity::Upstream,
                        )
                        .map_or(row.text.width(), |rect| rect.x.max(row.text.width()));
                    preview.grow_width(id, width, &mut d.widths);
                }
                if on_screen && y + row.text.height().max(height) > code.y {
                    d.stats.pinned_charge += row.charge;
                    d.stats.pinned_bytes += row.range.len();
                    self.visible.push((
                        row.clone(),
                        [
                            code.x + cfg.code_padding_left - f.scroll_offset().0 as f32,
                            y,
                        ],
                    ));
                }
                if row.charge <= MAX_BYTES
                    && !self.rows.iter().any(|cached| Rc::ptr_eq(cached, &row))
                {
                    while self.rows.len() == MAX_ENTRIES || d.stats.bytes + row.charge > MAX_BYTES {
                        d.stats.bytes -= self.rows.pop_front().unwrap().charge;
                    }
                    d.stats.bytes += row.charge;
                    self.rows.push_back(row);
                }
            }
            if preview.next_measure == preview.rows {
                d.unmeasured.remove(&id);
            }
            if let Some(old) = preview.band
                && Some(old) != preview.reservation()
            {
                let delta = if band.is_some() && top < f64::from(code.y) {
                    preview.heights.line_offset(anchor_row) - before_y
                } else {
                    0.
                };
                *d.pending_heights.entry(id).or_default() += delta;
            }
            if band.is_none() && preview.next_measure < preview.rows {
                break;
            }
        }
        for (&id, &delta) in &d.pending_heights {
            let preview = &d.previews[&id];
            if let Some(next) = preview.reservation()
                && Some(next) != preview.band
            {
                if delta != 0. {
                    frame.resize_compensated(next, delta);
                } else {
                    frame.resize(next);
                }
            }
        }
        if !frame.is_read_only() {
            d.pending_heights.clear();
        }
        self.prev_visible.clear();
        d.stats.entries = self.rows.len();
        d.stats.pinned_chunks = self.visible.len();
    }
}
struct Overlay {
    link: Link,
    owner: BlockOwnerId,
    labels: [LayerLabel; 6],

    cache: Cache,
}
impl Drop for Overlay {
    fn drop(&mut self) {
        if let Some(data) = self.link.upgrade() {
            data.borrow_mut().actions.clear()
        }
    }
}
impl EditorLayer for Overlay {
    fn invalidate_prepared_text(&mut self) {
        self.cache = Cache::default();
        if let Some(data) = self.link.upgrade() {
            let mut d = data.borrow_mut();
            d.actions.clear();
            d.stats = Default::default();
        }
    }
    fn is_retired(&self) -> bool {
        self.link.strong_count() == 0
    }
    fn band_owner(&self) -> Option<BlockOwnerId> {
        Some(self.owner)
    }
    fn pass(&self) -> EditorLayerPass {
        EditorLayerPass::ForegroundOverlay
    }
    fn prepare(&mut self, frame: &mut LayerPreparation<'_>, cache: &mut TextLayoutCache) {
        let Some(data) = self.link.upgrade() else {
            return;
        };
        let mut d = data.borrow_mut();
        d.actions.clear();
        if !d.binding.is_current() {
            return;
        }
        let f = frame.snapshot();
        self.cache.prepare(frame, cache, &mut d);
        let width = d.max_width(frame.config().word_wrap);
        if width != d.published_width {
            frame.reserve_width(self.owner, width);
        }
        if !frame.is_read_only() {
            return;
        }
        for (i, l) in self.labels.iter_mut().enumerate() {
            l.prepare(cache, frame.scale(), 12., i < 4)
        }
        d.actions.binding = Some(frame.attachment());
        if !d.admitted.is_empty() {
            for (_, map, paragraph, origin) in f.display_map().paragraphs() {
                map.inline_boxes_for_owner(self.owner, paragraph, |key, rect| {
                    let Some(p) = d.inline_preview(key) else {
                        return;
                    };
                    if p.status != Badge::Ready {
                        return;
                    }
                    let r = rect.translated(origin);
                    for (i, action) in p.actions() {
                        let slot =
                            Rect::new(r.x + 6. + 62. * i as f32, r.y + 1., 58., r.height - 2.);
                        if fully_visible(slot, f.interactive_code_rect()) {
                            d.actions.publish(0x4149_0000_0000_0000, slot, action);
                        }
                    }
                });
            }
        }
        for b in f.bands() {
            let Some(p) = d.owned_preview_mut(b.band()) else {
                continue;
            };
            if let Some(cue) = &mut p.eol {
                cue.prepare_with_privacy(cache, frame.scale(), 11., false, frame.is_protected());
            }
            if p.status != Badge::Ready {
                continue;
            }
            let r = b.rect();
            if r.width < 228. {
                continue;
            }
            for (i, action) in p.actions() {
                let rect = Rect::new(r.x + r.width - 146. + i as f32 * 70., r.y + 4., 64., 22.);
                if fully_visible(rect, f.interactive_code_rect()) {
                    d.actions.publish(0x4149_0000_0000_0000, rect, action)
                }
            }
        }
    }
    fn sizing_result(&mut self, request: LayerSizing, accepted: bool) {
        let Some(data) = self.link.upgrade() else {
            return;
        };
        let mut d = data.borrow_mut();
        match request {
            LayerSizing::Width(_, width) if accepted => d.published_width = width,
            LayerSizing::Resize(band) | LayerSizing::ResizeCompensated { band, .. } if accepted => {
                if let Some(p) = d.owned_preview_mut(band) {
                    p.band = Some(band);
                }
            }
            _ => {}
        }
    }
    fn hit_regions(&self, _: &PreparedViewportSnapshot, out: &mut Vec<OverlayHitRegion>) {
        if let Some(data) = self.link.upgrade() {
            out.extend(data.borrow().actions.hits.iter().map(|(h, _)| *h))
        }
    }
    fn paint(&self, f: &PreparedViewportSnapshot, ctx: &mut EditorPaintContext<'_>) {
        let Some(data) = self.link.upgrade() else {
            return;
        };
        let d = data.borrow();
        if !d.binding.is_current() {
            return;
        }
        let t = GhostDiffTheme::resolve(d.theme, f);
        let mut ink = self.cache.visible.iter().peekable();
        for b in f.bands() {
            let Some(p) = d.owned_preview(b.band()) else {
                continue;
            };
            let id = p.id;
            let Some(clip) = b.clipped_rect().intersection(f.interactive_code_rect()) else {
                continue;
            };
            ctx.with_clip(clip, 0., |ctx| {
                let r = b.rect();
                let bg = match p.status {
                    Badge::Streaming | Badge::Pending => t.modified,
                    Badge::Conflicted => t.conflict,
                    Badge::Ready => t.inserted,
                };
                ctx.fill_rect(r, t.inserted.line);
                ctx.fill_rect(Rect::new(r.x, r.y, r.width, HEADER), t.padding);
                ctx.fill_rect(Rect::new(r.x, r.y, 3., r.height), bg.gutter);
                let label = &self.labels[p.status as usize];
                let w = (label.width().ceil() + 18.).min((r.width - 20.).max(0.));
                ctx.rounded_rect(Rect::new(r.x + 10., r.y + 5., w, 20.), 5., bg.word);
                label.paint(
                    ctx,
                    Rect::new(r.x + 19., r.y, w - 9., HEADER),
                    f.theme().foreground,
                );
                if let Some(cue) = &p.eol {
                    let right = if p.status == Badge::Ready && r.width >= 228. {
                        150.
                    } else {
                        8.
                    };
                    cue.paint(
                        ctx,
                        Rect::new(r.x + w + 20., r.y, r.width - w - 20. - right, HEADER),
                        f.theme().foreground,
                    );
                }
                while let Some((row, origin)) = ink.next_if(|(row, _)| row.id == id) {
                    let i = p.words.partition_point(|r| r.end <= row.range.start);
                    for span in p.words[i..].iter().take_while(|r| r.start < row.range.end) {
                        rectangles(
                            &row.map,
                            &row.text,
                            *origin,
                            span.start.max(row.range.start)..span.end.min(row.range.end),
                            |r| ctx.rounded_rect(r, 2., t.inserted.word),
                        )
                    }
                    let _ = row
                        .text
                        .paint_glyphs(*origin, f.theme().foreground, &[], ctx);
                }
            });
        }
        for (hit, action) in &d.actions.hits {
            let accept = matches!(action, GhostDiffAction::Accept(_));
            pill(
                ctx,
                hit.bounds(),
                &self.labels[if accept { 4 } else { 5 }],
                if accept { t.accept } else { t.reject },
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_ending_cues_include_whole_paragraph_conversions() {
        fn counted_endings(old: &str, new: &str) -> Option<String> {
            let mut counts = Endings::new(old)?;
            Endings::count(&mut counts.new, false, new)?;
            counts.summary()
        }
        let mut counts = Endings::new("\n").unwrap();
        Endings::count(&mut counts.new, false, "\r").unwrap();
        Endings::count(&mut counts.new, true, "\n").unwrap();
        assert_eq!(counts.summary().as_deref(), Some("−1 LF · +1 CRLF"));
        assert_eq!(counted_endings("\n\n", "").as_deref(), Some("−2 LF"));
        assert_eq!(counted_endings("\n", "").as_deref(), Some("−1 LF"));
        assert_eq!(counted_endings("\r\n", "").as_deref(), Some("−1 CRLF"));
        assert_eq!(
            counted_endings("\n\r\n\r", "\n\n").as_deref(),
            Some("−1 LF · −1 CRLF · −1 CR · +2 LF")
        );
        assert_eq!(eol_change("a\nb", "a\r\nb", true), Some("LF → CRLF"));
        assert_eq!(eol_change("a\r\nb", "a\nb", true), Some("CRLF → LF"));
        assert_eq!(eol_change("a\n", "a\n\n", true), Some("+LF"));
        assert_eq!(eol_change("a\n\n", "a\n", true), Some("−LF"));
    }
    #[test]
    fn row_truncation_accounts_for_original_clusters_tabs_and_ellipsis() {
        for (at, cluster) in [(2047, "e\u{301}"), (2043, "👨‍👩‍👧‍👦"), (2044, "e\u{301}\u{301}")]
        {
            let rope = Rope::from(format!("{}{cluster}tail", "x".repeat(at)).as_str());
            let (map, end) = virtual_row(&rope, 0..rope.len_bytes(), 4);
            assert_eq!(end, at.min(2045));
            assert_eq!(map.text().unwrap(), format!("{}…", "x".repeat(end)));
            assert!(map.text().unwrap().len() <= MAX_ROW_BYTES);
        }
        let rope = Rope::from("abc\t".repeat(512).as_str());
        let (map, end) = virtual_row(&rope, 0..2048, 4);
        assert_eq!(end, 2048);
        assert_eq!(map.text().unwrap(), "abc ".repeat(512));
        let mut rope = Rope::from(format!("{}e", "x".repeat(2044)).as_str());
        for suffix in ["", "\u{301}", "\u{301}", "tail"] {
            rope = Rope::concat(rope, Rope::from(suffix));
            let (map, end) = virtual_row(&rope, 0..rope.len_bytes(), 4);
            assert!(map.text().unwrap().len() <= MAX_ROW_BYTES);
            assert_eq!(end, rope.snap_grapheme_floor(end));
            assert_eq!(
                end,
                if rope.len_bytes() > MAX_ROW_BYTES {
                    2044
                } else {
                    rope.len_bytes()
                }
            );
        }
    }
    #[test]
    fn streaming_and_offscreen_additions_visit_only_dirty_previews() {
        use AiStreamPacket::*;
        let store = SharedEditorStore::default();
        let doc = store
            .borrow_mut()
            .open_document(&"abc\n".repeat(3002), SettlementMode::Standalone);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut view = EditorView::from_store(store.clone(), key).unwrap();
        let mut ai =
            AiEditSession::new(AiSessionId(1), &store.borrow(), doc, Default::default()).unwrap();
        let begin = |i: usize| BeginHunk {
            hunk_id: AiHunkId(i as u64),
            seq: StreamSeq(0),
            base_revision: 0,
            range: i * 4..i * 4 + 1,
            expected_base: "a".into(),
        };
        for i in 0..=3000 {
            ai.apply_packet(&store.borrow(), begin(i)).unwrap();
            if i > 0 {
                ai.apply_packet(
                    &store.borrow(),
                    FinishHunk {
                        hunk_id: AiHunkId(i as u64),
                        seq: StreamSeq(1),
                    },
                )
                .unwrap();
            }
        }
        let mut ghost = GhostDiffSession::attach(&mut view);
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 500., 200.);
        ghost.sync(&ai, &mut view, &mut cache).unwrap();
        view.prepare_frame(bounds, &mut cache);
        assert!(ghost.data.borrow().visits.get() >= 3000);
        for (packet, count) in [
            (
                DeltaChunk {
                    hunk_id: AiHunkId(0),
                    seq: StreamSeq(1),
                    chunk: "x".into(),
                },
                3001,
            ),
            (begin(3001), 3002),
        ] {
            ghost.data.borrow().visits.set(0);
            ai.apply_packet(&store.borrow(), packet).unwrap();
            let cost =
                allocation_counter::measure(|| ghost.sync(&ai, &mut view, &mut cache).unwrap());
            assert!(cost.bytes_total < 32768, "{cost:?}");
            view.prepare_frame(bounds, &mut cache);
            assert_eq!(view.snapshot().overview_markers().len(), count);
            assert_eq!(ghost.data.borrow().visits.get(), 2);
        }
    }
    #[test]
    fn virtual_anchor_stays_at_the_same_pixel_while_prefix_grows() {
        use AiStreamPacket::*;
        let store = SharedEditorStore::default();
        let doc = store
            .borrow_mut()
            .open_document("a", SettlementMode::Standalone);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut view = EditorView::from_store(store.clone(), key).unwrap();
        view.set_config(EditorViewConfig::default().with(|c| {
            c.word_wrap = true;
            c.max_off_viewport_measurements_per_frame = 4;
        }));
        let mut ai =
            AiEditSession::new(AiSessionId(1), &store.borrow(), doc, Default::default()).unwrap();
        let hunk_id = AiHunkId(1);
        for packet in [
            BeginHunk {
                hunk_id,
                base_revision: 0,
                range: 0..1,
                expected_base: "a".into(),
                seq: StreamSeq(0),
            },
            DeltaChunk {
                hunk_id,
                seq: StreamSeq(1),
                chunk: format!("{}\n", "word ".repeat(18)).repeat(10000),
            },
        ] {
            ai.apply_packet(&store.borrow(), packet).unwrap();
        }
        let mut ghost = GhostDiffSession::attach(&mut view);
        let mut cache = TextLayoutCache::with_bundled_fonts();
        let bounds = Rect::new(0., 0., 290., 290.);
        ghost.sync(&ai, &mut view, &mut cache).unwrap();
        view.prepare_frame(bounds, &mut cache);
        let row = 8_000;
        let position = || {
            ghost
                .data
                .borrow()
                .previews
                .values()
                .next()
                .unwrap()
                .heights
                .line_offset(row)
        };
        let id = view.snapshot().bands()[0].band().id();
        let initial = position();
        view.set_scroll(
            0.,
            view.block_band_top(id).unwrap() + f64::from(HEADER) + initial + 7.50390625,
        );
        for _ in 0..32 {
            view.prepare_frame(bounds, &mut cache);
            let top = view.snapshot().bands()[0].top() + f64::from(HEADER);
            let d = ghost.data.borrow();
            let p = &d.previews[&hunk_id];
            let first = p.heights.line_at_offset(-top, p.rows);
            assert_eq!(first, row);
            assert_eq!(top + p.heights.line_offset(first), -7.50390625);
        }
        assert!(position() > initial + 1000.);
    }
}
