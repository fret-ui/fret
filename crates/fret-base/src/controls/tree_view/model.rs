#[path = "delta.rs"]
pub(super) mod delta;

use std::{marker::PhantomData, ops::Deref};

use fret_core::{CollectionTopology, ItemEligibility, NavDelegate};

use crate::{
    VirtualFocusAnchor,
    fuzzy::fuzzy_match,
    runtime::collection::{
        KeyOrder, ordered_selection, prepare_range_cursor, repair_selection_endpoints,
        same_selection, sync_selection_readback,
    },
    virtual_axis::{ReadingAnchor, SizeModel},
};

use super::*;

pub(super) fn row_height(pixels: Option<f64>) -> f32 {
    pixels
        .map(|px| px as f32)
        .filter(|height| height.is_finite() && *height > 0.0)
        .unwrap_or(24.0)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Visible {
    pub(super) index: usize,
    pub(super) end: usize,
}

#[derive(Debug)]
pub(super) struct Entry {
    pub(super) row: TreeRow,
    pub(super) key: RowKey,
    pub(super) name_revision: u64,
    pub(super) identity_generation: u64,
    pub(super) kept_children: usize,
    kept_before: usize,
    pinned: bool,
    pub(super) parent: Option<usize>,
    pub(super) children: Vec<usize>,
    pub(super) depth: usize,
    preorder: usize,
    subtree_len: usize,
    matches: usize,
    matched: Option<FuzzyMatch>,
    hidden: bool,
    kept: bool,
    pub(super) visible: Option<Visible>,
}

#[derive(Debug, Default)]
pub(super) struct Model {
    pub(super) entries: Vec<Entry>,
    pub(super) indices: FxHashMap<RowKey, usize>,
    pub(super) roots: Vec<usize>,
    kept_roots: usize,
    preorder: Vec<usize>,
    free: Vec<usize>,
    draft_pin: Option<usize>,
    next_identity: u64,
    changes: Box<delta::Changes>,
    pub(super) visible: Vec<usize>,
    pub(super) query: SmolStr,
    pub(super) locked_rows: FxHashSet<RowKey>,
}

impl Model {
    fn new<Key: Into<RowKey>>(
        rows: impl IntoIterator<Item = TreeRow<Key>>,
    ) -> Result<Self, TreeViewError> {
        let mut model = Self::default();
        let mut parents = Vec::new();
        for row in rows {
            let key = row.key.into();
            if model
                .indices
                .insert(key.clone(), model.entries.len())
                .is_some()
            {
                return Err(TreeViewError::DuplicateKey(key));
            }
            let parent = row.parent.map(Into::into);
            model.entries.push(Entry {
                row: TreeRow {
                    key: key.focus_key(),
                    label: row.label,
                    parent: parent.as_ref().map(RowKey::focus_key),
                    expanded: row.expanded,
                    disabled: row.disabled,
                },
                key,
                name_revision: 0,
                identity_generation: 0,
                kept_children: 0,
                kept_before: 0,
                pinned: false,
                parent: None,
                children: Vec::new(),
                depth: 0,
                preorder: 0,
                subtree_len: 1,
                matches: 0,
                matched: None,
                hidden: false,
                kept: true,
                visible: None,
            });
            parents.push(parent);
        }
        for (index, parent) in parents.into_iter().enumerate() {
            if let Some(key) = parent {
                let parent = model
                    .indices
                    .get(&key)
                    .copied()
                    .ok_or(TreeViewError::MissingParent(key))?;
                model.entries[index].parent = Some(parent);
                model.entries[parent].children.push(index);
            } else {
                model.roots.push(index);
            }
        }
        model.index_order();
        if model.preorder.len() != model.entries.len() {
            return Err(TreeViewError::Cycle);
        }
        for &i in model.preorder.iter().rev() {
            if let Some(parent) = model.entries[i].parent {
                model.entries[parent].subtree_len += model.entries[i].subtree_len;
            }
        }
        model.rebuild();
        Ok(model)
    }

    pub(super) fn get(&self, key: &RowKey) -> Option<&Entry> {
        Some(&self.entries[*self.indices.get(key)?])
    }

    pub(super) fn get_address(&self, key: &str) -> Option<&Entry> {
        self.get(&RowKey::from_focus_key(key)?)
    }

    pub(super) fn focus_index(&self, key: &RowKey) -> Option<usize> {
        let entry = self.get(key).filter(|entry| !entry.row.disabled)?;
        Some(entry.visible?.index)
    }

    fn index_order(&mut self) {
        self.preorder.clear();
        let mut pending: Vec<_> = self.roots.iter().rev().copied().collect();
        while let Some(index) = pending.pop() {
            let entries = &mut self.entries;
            entries[index].depth = entries[index]
                .parent
                .map_or(0, |parent| entries[parent].depth + 1);
            entries[index].preorder = self.preorder.len();
            pending.extend(entries[index].children.iter().rev().copied());
            self.preorder.push(index);
        }
    }

    pub(super) fn has_draft_pin(&self) -> bool {
        self.draft_pin.is_some()
    }

    fn recover_order(&mut self) {
        self.index_order();
        self.rebuild();
    }

    fn count_sibling(&mut self, index: usize) {
        let count = match self.entries[index].parent {
            Some(parent) => &mut self.entries[parent].kept_children,
            None => &mut self.kept_roots,
        };
        let before = *count;
        *count += 1;
        self.entries[index].kept_before = before;
    }

    fn rebuild(&mut self) {
        let filtering = !self.query.is_empty();
        self.visible.clear();
        for &i in &self.preorder {
            self.entries[i].pinned = false;
            self.entries[i].kept_children = 0;
        }
        let mut pin = self.draft_pin;
        while let Some(i) = pin {
            self.entries[i].pinned = true;
            pin = self.entries[i].parent;
        }
        for &i in &self.preorder {
            let entry = &mut self.entries[i];
            entry.visible = None;
            entry.matched = filtering
                .then(|| fuzzy_match(&entry.row.label, &self.query))
                .flatten();
            entry.matches = usize::from(entry.matched.is_some());
            entry.kept = !entry.hidden && (!filtering || entry.matched.is_some() || entry.pinned);
        }
        if filtering {
            for &index in self.preorder.iter().rev() {
                if self.entries[index].kept
                    && let Some(parent) = self.entries[index].parent
                {
                    self.entries[parent].matches += self.entries[index].matches;
                    self.entries[parent].kept = !self.entries[parent].hidden;
                }
            }
        }
        self.kept_roots = 0;
        for offset in 0..self.preorder.len() {
            let index = self.preorder[offset];
            if !self.entries[index].kept {
                continue;
            }
            self.count_sibling(index);
            if self.entries[index]
                .parent
                .is_some_and(|parent| self.entries[parent].visible.is_none() || !self.open(parent))
            {
                continue;
            }
            let visible = self.visible.len();
            self.visible.push(index);
            self.entries[index].visible = Some(Visible {
                index: visible,
                end: visible + 1,
            });
        }
        for &index in self.visible.iter().rev() {
            if let Some(parent) = self.entries[index].parent
                && let Some(end) = self.entries[index].visible.map(|visible| visible.end)
                && let Some(visible) = self.entries[parent].visible.as_mut()
            {
                visible.end = visible.end.max(end);
            }
        }
    }

    fn key(&self, index: usize) -> Option<&RowKey> {
        self.visible
            .get(index)
            .map(|&entry| &self.entries[entry].key)
    }

    fn nearest_index(&self, old_order: &[RowKey], index: usize, enabled: bool) -> Option<usize> {
        for distance in 0..old_order.len() {
            for pos in [index.checked_add(distance), index.checked_sub(distance)]
                .into_iter()
                .flatten()
            {
                if let Some(entry) = old_order.get(pos).and_then(|key| self.get(key))
                    && (!enabled || !entry.row.disabled)
                    && let Some(visible) = entry.visible
                {
                    return Some(visible.index);
                }
            }
        }
        None
    }

    pub(super) fn visible_ancestor(&self, key: &RowKey) -> Option<&Entry> {
        successors(self.get(key), |entry| {
            entry.parent.map(|index| &self.entries[index])
        })
        .find(|entry| entry.visible.is_some() && !entry.row.disabled)
    }

    pub(super) fn allows_drop_target(&self, target: &RowKey, zone: DropZone) -> bool {
        self.get(target).is_some_and(|entry| {
            !entry.row.disabled
                && !self.locked_rows.contains(target)
                && (zone == DropZone::Inside
                    || entry
                        .parent
                        .is_none_or(|parent| !self.locked_rows.contains(&self.entries[parent].key)))
        })
    }

    pub(super) fn can_drop(&self, from: &RowKey, to: &RowKey, zone: DropZone) -> bool {
        if self.locked_rows.contains(from) || !self.allows_drop_target(to, zone) {
            return false;
        }
        let Some((&from, &to)) = self.indices.get(from).zip(self.indices.get(to)) else {
            return false;
        };
        if from == to || self.entries[from].row.disabled {
            return false;
        }
        let parent = match zone {
            DropZone::Inside => Some(to),
            DropZone::Before | DropZone::After => self.entries[to].parent,
        };
        !successors(parent, |&index| self.entries[index].parent).any(|index| index == from)
    }
}

pub(super) struct TreeTopology<'a> {
    model: &'a Model,
    mounted: Option<(&'a UiTree, &'a Rows)>,
}

impl TreeTopology<'_> {
    pub(super) fn keys_in(&self, range: Range<usize>) -> impl DoubleEndedIterator<Item = &RowKey> {
        self.model.visible[range]
            .iter()
            .map(|&index| &self.model.entries[index].key)
    }

    pub(super) fn focusable(&self, key: &RowKey) -> bool {
        self.eligibility(key).is_focusable()
    }

    pub(super) fn restore_index(
        &self,
        anchor: &VirtualFocusAnchor<RowKey>,
        parent: Option<&RowKey>,
    ) -> Option<usize> {
        let focus_index = |key| self.presentation_index(key).filter(|_| self.focusable(key));
        focus_index(anchor.key()).or_else(|| {
            let siblings = if let Some(parent) = parent {
                &self.model.get(parent)?.children
            } else {
                &self.model.roots
            };
            anchor
                .nearest_index(
                    siblings
                        .iter()
                        .filter_map(|&index| focus_index(&self.model.entries[index].key)),
                )
                .or_else(|| parent.and_then(focus_index))
        })
    }

    pub(super) fn live_model_row(&self, key: &RowKey) -> bool {
        self.eligibility(key).is_selectable()
    }

    pub(super) fn focusable_ancestor(&self, entry: &Entry) -> Option<&Entry> {
        successors(self.model.get(&entry.key), |entry| {
            entry.parent.map(|index| &self.model.entries[index])
        })
        .find(|entry| self.focusable(&entry.key))
    }

    pub(super) fn drag_keys(
        &self,
        key: &RowKey,
        selection: &SelectionCore<RowKey>,
    ) -> SmallVec<[RowKey; 2]> {
        if !self.live_model_row(key) {
            return SmallVec::new();
        }
        if selection.len() < 2 || !selection.contains(key) {
            return std::iter::once(key.clone()).collect();
        }
        let model = self.model;
        let selected = |key: &RowKey| selection.contains(key) && self.live_model_row(key);
        model
            .preorder
            .iter()
            .filter_map(|&index| {
                let entry = &model.entries[index];
                (selected(&entry.key)
                    && !successors(entry.parent, |&index| model.entries[index].parent)
                        .any(|parent| selected(&model.entries[parent].key)))
                .then(|| entry.key.clone())
            })
            .collect()
    }
}

impl CollectionTopology<RowKey> for TreeTopology<'_> {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
        let Some(entry) = self.model.get(key) else {
            return ItemEligibility::empty();
        };
        if entry.visible.is_none() {
            return ItemEligibility::EXISTS;
        }
        let mut flags = self.mounted.map_or(ItemEligibility::all(), |(tree, rows)| {
            rows.item_eligibility(tree, entry)
        });
        if entry.row.disabled {
            flags.remove(ItemEligibility::FOCUSABLE | ItemEligibility::SELECTABLE);
        }
        flags
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.keys_in(0..self.model.visible.len())
    }

    fn presentation_index(&self, key: &RowKey) -> Option<usize> {
        Some(self.model.get(key)?.visible?.index)
    }

    fn range<'a>(&'a self, anchor: &RowKey, head: &RowKey) -> impl Iterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        let range = self
            .presentation_index(anchor)
            .zip(self.presentation_index(head))
            .map_or(0..0, |(start, end)| start.min(end)..start.max(end) + 1);
        self.keys_in(range)
    }
}

#[derive(Default)]
pub(super) struct TreeNavigation<'model>(PhantomData<&'model Model>);

impl<'model> NavDelegate<RowKey> for TreeNavigation<'model> {
    type Topology = TreeTopology<'model>;

    fn navigate<'a>(
        &self,
        topology: &'a Self::Topology,
        from: Option<&RowKey>,
        direction: NavDirection,
    ) -> Option<&'a RowKey> {
        let index = from.and_then(|key| topology.presentation_index(key));
        let len = topology.model.visible.len();
        match direction {
            NavDirection::Up => topology
                .keys_in(0..index.unwrap_or(len))
                .rfind(|key| topology.focusable(key)),
            NavDirection::Down => topology
                .keys_in(index.map_or(0, |index| index + 1)..len)
                .find(|key| topology.focusable(key)),
            _ => None,
        }
    }
}

pub(super) enum TreeAxis<'a> {
    Borrowed(&'a VirtualAxis),
    Owned(VirtualAxis),
}

impl Deref for TreeAxis<'_> {
    type Target = VirtualAxis;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(axis) => axis,
            Self::Owned(axis) => axis,
        }
    }
}

impl TreeView {
    pub(super) fn topology<'a>(&'a self, tree: &'a UiTree) -> TreeTopology<'a> {
        TreeTopology {
            model: &self.model,
            mounted: self.rows.as_ref().map(|rows| (tree, rows)),
        }
    }

    pub(super) fn sync_selection(&mut self, accepted: &UiValue) {
        if self
            .selection_stamp
            .as_ref()
            .is_none_or(|old| !same_selection(old, accepted))
        {
            sync_selection_readback(
                &mut self.selection,
                &mut self.selection_delta,
                row_keys(accepted),
            );
            self.selection_stamp = Some(accepted.clone());
        }
    }

    pub(in crate::runtime) fn selection_accepted(&mut self, key: EditKey) {
        if let Some((_, cursor)) = self.pending_cursor.take_if(|(pending, _)| *pending == key) {
            self.selection.set_cursor(key.seat, cursor);
        }
    }

    pub(super) fn select_value(
        &mut self,
        tree: &UiTree,
        accepted: &UiValue,
        key: &RowKey,
        seat: SeatId,
        (modifiers, fallback_anchor): (fret_core::Modifiers, Option<RowKey>),
    ) -> Option<(UiValue, SeatSelectionCursor<RowKey>)> {
        let mut selection = std::mem::take(&mut self.selection);
        let mut delta = std::mem::take(&mut self.selection_delta);
        let topology = self.topology(tree);
        let previous = selection.cursor(seat).cloned().unwrap_or_default();
        let proposal = topology.eligibility(key).is_selectable().then(|| {
            if modifiers.shift && self.multiple {
                prepare_range_cursor(&mut selection, seat, &topology, fallback_anchor);
            }
            selection.select_with_modifiers(seat, key, modifiers, &topology, &mut delta);
            let cursor = selection.cursor(seat).cloned().unwrap_or_default();
            let value = if self.multiple {
                ordered_selection(&selection, |key| Some(self.model.get(key)?.preorder))
            } else {
                key.to_value()
            };
            (value, cursor)
        });
        selection.set_cursor(seat, previous);
        self.selection = selection;
        self.selection_delta = delta;
        self.selection_stamp = None;
        self.sync_selection(accepted);
        proposal
    }

    /// Iterates text addresses in visible preorder, including rows outside the viewport.
    pub fn visible_keys(&self) -> impl ExactSizeIterator<Item = &TextRowKey> + '_ {
        self.model
            .visible
            .iter()
            .map(|&index| &self.model.entries[index].row.key)
    }

    /// Iterates the visible preorder using each row's original key kind.
    pub fn visible_typed_keys(&self) -> impl ExactSizeIterator<Item = &RowKey> + '_ {
        self.model
            .visible
            .iter()
            .map(|&index| &self.model.entries[index].key)
    }

    /// Returns visible row keys whose vertical content-space span intersects `[start_y, end_y]`,
    /// including virtualized rows that are not currently mounted.
    pub fn visible_keys_in_span(&self, start_y: f64, end_y: f64) -> Vec<&TextRowKey> {
        if self.model.visible.is_empty() || !start_y.is_finite() || !end_y.is_finite() {
            return Vec::new();
        }
        let lo = start_y.min(end_y).max(0.0);
        let hi = start_y.max(end_y);
        if hi <= 0.0 {
            return Vec::new();
        }
        let Ok(axis) = self.axis() else {
            return Vec::new();
        };
        let total = axis.total_size();
        if lo >= total {
            return Vec::new();
        }
        let clamped_hi = hi.min(total);
        let extent = (clamped_hi - lo).max(f64::EPSILON);
        let frame = axis.begin_frame(lo, extent, ScrollAnchor::Start);
        let plan = axis.plan(&frame, 0, &[], &[]);
        plan.visible
            .filter_map(|index| self.model.visible.get(index))
            .map(|&entry| &self.model.entries[entry].row.key)
            .collect()
    }

    /// Reads the logical row, including rows hidden by a collapsed branch or a filter.
    pub fn row(&self, key: &str) -> Option<&TreeRow> {
        Some(&self.model.get_address(key)?.row)
    }

    /// Reads presentation metadata using the row's [`RowKey::focus_key`] address.
    pub fn row_info(&self, key: &str) -> Option<TreeRowInfo<'_>> {
        self.row_info_by_key(&self.model.get_address(key)?.key)
    }

    /// Reads presentation metadata by typed key. Hidden or unknown rows return `None`.
    pub fn row_info_by_key(&self, key: &RowKey) -> Option<TreeRowInfo<'_>> {
        let entry = self.model.get(key)?;
        let visible = entry.visible?;
        Some(TreeRowInfo {
            row: &entry.row,
            depth: entry.depth,
            index: visible.index,
            position_in_set: entry.kept_before + 1,
            size_of_set: entry.parent.map_or(self.model.kept_roots, |parent| {
                self.model.entries[parent].kept_children
            }),
            expanded: visible.end > visible.index + 1,
            matched: entry.matched.as_ref(),
        })
    }

    /// Computes the indentation strokes for a visible row's text address.
    pub fn indent_guides(&self, key: &str) -> Option<IndentGuides> {
        let mut entry = self.model.get_address(key)?;
        entry.visible?;
        let mut guides = IndentGuides::default();
        let mut nearest = true;
        while let Some(parent) = entry.parent.map(|index| &self.model.entries[index]) {
            let continues = entry.kept_before + 1 < parent.kept_children;
            if continues || nearest {
                guides.spans.push(IndentGuideSpan {
                    ancestor: parent.row.key.clone(),
                    depth: parent.depth,
                    span: 0.0..if continues { 1.0 } else { 0.5 },
                });
            }
            nearest = false;
            entry = parent;
        }
        guides.spans.reverse();
        Some(guides)
    }

    pub(super) fn axis(&self) -> Result<TreeAxis<'_>, TreeViewError> {
        if let Some(axis) = &self.axis_cache
            && axis.band_count() == self.model.visible.len()
        {
            return Ok(TreeAxis::Borrowed(axis));
        }
        self.axis_for(&self.model).map(TreeAxis::Owned)
    }

    pub(super) fn ensure_axis_cache(&mut self) -> Result<&mut VirtualAxis, TreeViewError> {
        let stale = self
            .axis_cache
            .as_ref()
            .is_none_or(|axis| axis.band_count() != self.model.visible.len());
        if stale {
            self.axis_cache = Some(self.axis_for(&self.model)?);
        }
        Ok(self.axis_cache.as_mut().expect("populated tree axis cache"))
    }

    pub(super) fn effective_row_height(&self, key: &RowKey) -> f32 {
        if let Some(&manual) = self.row_heights.get(key) {
            return manual;
        }
        if self.variable_row_height
            && let Some(&measured) = self.auto_row_heights.get(key)
        {
            return measured;
        }
        self.row_height
    }

    pub(super) fn resize_cached_row_height(
        &mut self,
        key: &RowKey,
        height: f32,
        previous_height: f32,
    ) -> Result<bool, TreeViewError> {
        let Some(visible) = self.model.get(key).and_then(|entry| entry.visible) else {
            return Ok(false);
        };
        if let Some(axis) = &mut self.axis_cache
            && axis.band_count() == self.model.visible.len()
        {
            let _ = axis
                .resize(visible.index, f64::from(height))
                .ok_or(TreeViewError::InvalidGeometry)?;
            if !axis.total_size().is_finite() || axis.total_size() > f64::from(f32::MAX) {
                let _ = axis.resize(visible.index, f64::from(previous_height));
                return Err(TreeViewError::InvalidGeometry);
            }
            return Ok(true);
        }
        let axis = self.axis_for(&self.model)?;
        self.axis_cache = Some(axis);
        Ok(true)
    }

    fn axis_for(&self, model: &Model) -> Result<VirtualAxis, TreeViewError> {
        self.axis_for_height(model, self.row_height)
    }

    pub(super) fn axis_for_height(
        &self,
        model: &Model,
        row_height: f32,
    ) -> Result<VirtualAxis, TreeViewError> {
        let mut axis = VirtualAxis::new(
            model.visible.len(),
            1,
            SizeModel::Uniform(f64::from(row_height)),
        )
        .ok_or(TreeViewError::InvalidGeometry)?;
        if self.variable_row_height {
            for (key, &height) in &self.auto_row_heights {
                if !self.row_heights.contains_key(key)
                    && let Some(visible) = model
                        .indices
                        .get(key)
                        .and_then(|&index| model.entries[index].visible)
                {
                    axis.resize(visible.index, f64::from(height))
                        .ok_or(TreeViewError::InvalidGeometry)?;
                }
            }
        }
        for (key, &height) in &self.row_heights {
            if let Some(visible) = model
                .indices
                .get(key)
                .and_then(|&index| model.entries[index].visible)
            {
                axis.resize(visible.index, f64::from(height))
                    .ok_or(TreeViewError::InvalidGeometry)?;
            }
        }
        (axis.total_size().is_finite() && axis.total_size() <= f64::from(f32::MAX))
            .then_some(axis)
            .ok_or(TreeViewError::InvalidGeometry)
    }

    pub(super) fn invalidate_rows(&mut self) {
        self.row_revision = self.row_revision.wrapping_add(1);
        if let Some(rows) = &mut self.rows {
            rows.dirty = true;
            rows.geometry_dirty = true;
            rows.variable_feedback_passes = 0;
        }
    }

    pub(super) fn invalidate_geometry(&mut self) {
        self.row_revision = self.row_revision.wrapping_add(1);
        if let Some(rows) = &mut self.rows {
            rows.geometry_dirty = true;
        }
    }

    fn model_position(&self, tree: &UiTree) -> (Vec<RowKey>, Option<(ReadingAnchor<RowKey>, f64)>) {
        let order: Vec<_> = self.visible_typed_keys().cloned().collect();
        (order, self.reading_anchor(tree))
    }

    pub(super) fn reading_anchor(&self, tree: &UiTree) -> Option<(ReadingAnchor<RowKey>, f64)> {
        self.rows.as_ref().and_then(|rows| {
            let axis = self.axis().ok()?;
            let viewport = rows.viewport(tree, self.row_height);
            let native = rows.pending_scroll.unwrap_or(viewport.offset);
            let (offset, extent) = viewport.visible(&axis, native);
            if extent == 0.0 {
                return None;
            }
            let limit = axis.scroll_limit(viewport.extent);
            let band = axis.lookup(offset);
            let anchor = ReadingAnchor::capture(
                &axis,
                offset,
                extent,
                if limit > 0.0 && offset <= limit {
                    ScrollAnchor::End
                } else {
                    ScrollAnchor::Start
                },
                band,
                self.model.key(band)?.clone(),
            );
            Some((anchor, (offset - native).max(0.0)))
        })
    }

    pub(super) fn reading_anchor_for_measurement(
        &self,
        tree: &UiTree,
        newly_measured_indices: &[usize],
    ) -> Option<(ReadingAnchor<RowKey>, f64)> {
        self.rows.as_ref().and_then(|rows| {
            let axis = self.axis().ok()?;
            let viewport = rows.viewport(tree, self.row_height);
            let native = rows.pending_scroll.unwrap_or(viewport.offset);
            let (offset, extent) = viewport.visible(&axis, native);
            if extent == 0.0 {
                return None;
            }
            let limit = axis.scroll_limit(viewport.extent);
            let top_band = axis.lookup(offset);
            // When scrolled past the top and the leading visible row is itself being measured
            // for the first time (e.g. scrolling upward into unmeasured rows), anchor to the
            // first visible row that is NOT newly measured so existing reading content stays
            // fixed at 0px drift instead of getting pushed down.
            if offset > 0.0 && newly_measured_indices.contains(&top_band) {
                let count = axis.band_count();
                for cand in (top_band + 1)..count {
                    let cand_start = axis.prefix(cand);
                    if cand_start >= offset + extent {
                        break;
                    }
                    if !newly_measured_indices.contains(&cand)
                        && let Some(key) = self.model.key(cand)
                    {
                        let anchor = ReadingAnchor {
                            key: key.clone(),
                            index: cand,
                            within_row_offset: 0.0,
                            at_tail: false,
                        };
                        let leading = (offset - native).max(0.0) + (cand_start - offset);
                        return Some((anchor, leading));
                    }
                }
            }
            let anchor = ReadingAnchor::capture(
                &axis,
                offset,
                extent,
                if limit > 0.0 && offset <= limit {
                    ScrollAnchor::End
                } else {
                    ScrollAnchor::Start
                },
                top_band,
                self.model.key(top_band)?.clone(),
            );
            Some((anchor, (offset - native).max(0.0)))
        })
    }

    fn check_model_position(
        &self,
        tree: &UiTree,
        model: &Model,
        order: &[RowKey],
        reading: Option<&(ReadingAnchor<RowKey>, f64)>,
    ) -> Result<Option<f64>, TreeViewError> {
        let axis = self.axis_for(model)?;
        let Some(rows) = &self.rows else {
            return Ok(None);
        };
        let viewport = rows.viewport(tree, self.row_height);
        let scroll = reading.map(|(reading, leading)| {
            let index = model
                .get(&reading.key)
                .and_then(|entry| entry.visible)
                .map(|visible| visible.index)
                .or_else(|| model.nearest_index(order, reading.index, false));
            reading.restore(&axis, viewport.extent, index) - leading
        });
        if rows.skin.capacity.is_some() {
            rows.plan(
                tree,
                model,
                &axis,
                self.row_height,
                self.rename.as_ref(),
                scroll,
            )?;
            if let Some(scroll) = scroll {
                let reachable = viewport.reachable(scroll);
                if reachable != scroll {
                    rows.plan(
                        tree,
                        model,
                        &axis,
                        self.row_height,
                        self.rename.as_ref(),
                        Some(reachable),
                    )?;
                }
            }
        }
        Ok(scroll)
    }

    fn apply_model_position(&mut self, tree: &UiTree, order: &[RowKey], scroll: Option<f64>) {
        self.axis_cache = None;
        let model = &self.model;
        let topology = TreeTopology {
            model,
            mounted: self.rows.as_ref().map(|rows| (tree, rows)),
        };
        if self.multiple {
            repair_selection_endpoints(
                &mut self.selection,
                &mut self.pending_cursor,
                &mut self.selection_delta,
                &KeyOrder::new(order),
                &topology,
            );
            self.selection_stamp = None;
        }
        self.focus_requests.retain_cursors(|key| {
            let next = model
                .get(key)
                .filter(|entry| entry.visible.is_some() && !entry.row.disabled)
                .map(|entry| &entry.key)
                .or_else(|| {
                    let Some(index) = order.iter().position(|old| old == key) else {
                        return model.visible_ancestor(key).map(|e| &e.key);
                    };
                    model
                        .nearest_index(order, index, true)
                        .and_then(|index| model.key(index))
                        .or_else(|| {
                            topology
                                .presentation_order()
                                .find(|key| topology.focusable(key))
                        })
                });
            if let Some(next) = next {
                key.clone_from(next);
                true
            } else {
                false
            }
        });
        self.focus_requests
            .retain(|request| model.focus_index(&request.key).is_some());
        if let Some(rows) = &mut self.rows {
            rows.pending_scroll = scroll;
        }
        self.invalidate_rows();
    }

    pub(super) fn set_expanded(
        &mut self,
        tree: &UiTree,
        indices: &[usize],
        expanded: bool,
    ) -> Result<Vec<RowKey>, TreeViewError> {
        if !self.model.query.is_empty() {
            return Ok(Vec::new());
        }
        let changed: Vec<_> = indices
            .iter()
            .copied()
            .filter(|&index| {
                let entry = &self.model.entries[index];
                !entry.row.disabled && entry.kept_children != 0 && entry.row.expanded != expanded
            })
            .collect();
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let (order, reading) = self.model_position(tree);
        for &index in &changed {
            self.model.entries[index].row.expanded = expanded;
        }
        self.model.rebuild();
        match self.check_model_position(tree, &self.model, &order, reading.as_ref()) {
            Ok(scroll) => {
                self.apply_model_position(tree, &order, scroll);
                Ok(changed
                    .into_iter()
                    .map(|index| self.model.entries[index].key.clone())
                    .collect())
            }
            Err(error) => {
                for index in changed {
                    self.model.entries[index].row.expanded = !expanded;
                }
                self.model.rebuild();
                Err(error)
            }
        }
    }

    pub(super) fn land_cursor(&mut self, seat: SeatStamp, key: RowKey) {
        self.focus_requests.set_cursor(seat, key);
        self.active_cursor_seat = Some(seat);
    }

    pub(super) fn active_entry(
        &self,
        tree: &UiTree,
        value: &UiValue,
        seat: SeatId,
    ) -> Option<&Entry> {
        self.focus_requests
            .cursor(tree.seat_stamp(seat))
            .and_then(|key| self.model.visible_ancestor(key))
            .or_else(|| self.default_active_entry(value))
    }

    pub(super) fn navigation_entry(
        &self,
        tree: &UiTree,
        control_root: NodeId,
        accepted: &UiValue,
        seat: SeatId,
    ) -> Option<&Entry> {
        self.focus_request(seat)
            .filter(|request| request.is_current(tree, control_root))
            .and_then(|request| self.model.get(&request.key))
            .or_else(|| self.active_entry(tree, accepted, seat))
    }

    pub(super) fn default_active_entry(&self, value: &UiValue) -> Option<&Entry> {
        row_keys(value)
            .find_map(|key| self.model.visible_ancestor(&key))
            .or_else(|| {
                self.model
                    .visible
                    .iter()
                    .map(|&index| &self.model.entries[index])
                    .find(|entry| !entry.row.disabled)
            })
    }
}

impl BaseRuntime {
    /// Replaces the logical rows. Surviving visible keys keep their pooled slots.
    pub fn set_tree_view_rows(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        rows: impl IntoIterator<Item = TreeRow>,
    ) -> Result<(), TreeViewError> {
        self.replace_tree_view_rows(tree, store, id, rows)
    }

    /// Replaces the logical rows with typed keys. Pinning, selection and action
    /// payloads preserve their key types across template reassignments.
    pub fn set_tree_view_rows_by_key(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        rows: impl IntoIterator<Item = TreeRow<RowKey>>,
    ) -> Result<(), TreeViewError> {
        self.replace_tree_view_rows(tree, store, id, rows)
    }

    fn replace_tree_view_rows<Key: Into<RowKey>>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        rows: impl IntoIterator<Item = TreeRow<Key>>,
    ) -> Result<(), TreeViewError> {
        if !self.owns(tree, store) {
            return Err(TreeViewError::Unavailable);
        }
        let view = self.tree_view_mut(id).ok_or(TreeViewError::Unavailable)?;
        let mut model = Model::new(rows)?;
        model.next_identity = view.model.next_identity;
        for entry in &mut model.entries {
            if let Some(previous) = view.model.get(&entry.key) {
                entry.identity_generation = previous.identity_generation;
                entry.name_revision = previous
                    .name_revision
                    .wrapping_add(u64::from(entry.row.label != previous.row.label));
            } else {
                model.next_identity = model
                    .next_identity
                    .checked_add(1)
                    .ok_or(TreeViewError::Unavailable)?;
                entry.identity_generation = model.next_identity;
            }
        }
        if !view.model.query.is_empty() {
            model.query = view.model.query.clone();
            model.rebuild();
        }
        let (order, reading) = view.model_position(tree);
        let scroll = view.check_model_position(tree, &model, &order, reading.as_ref())?;
        model.locked_rows = std::mem::take(&mut view.model.locked_rows);
        view.model = model;
        view.row_heights
            .retain(|key, _| view.model.get(key).is_some());
        view.auto_row_heights
            .retain(|key, _| view.model.get(key).is_some());
        view.apply_model_position(tree, &order, scroll);
        self.refresh_tree_view(tree, store, id)
    }

    /// Overrides the measured height of a logical row; `None` restores the skin default.
    pub fn set_tree_row_height(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: &str,
        height: Option<f32>,
    ) -> Result<bool, TreeViewError> {
        if !self.owns(tree, store) {
            return Err(TreeViewError::Unavailable);
        }
        if height.is_some_and(|height| !height.is_finite() || height <= 0.0) {
            return Err(TreeViewError::InvalidGeometry);
        }
        let view = self.tree_view_mut(id).ok_or(TreeViewError::Unavailable)?;
        let Some(key) = view.model.get_address(key).map(|entry| entry.key.clone()) else {
            return Ok(false);
        };
        if view.row_heights.get(&key).copied() == height {
            return Ok(false);
        }
        let previous_height = view.effective_row_height(&key);
        let can_update_in_place = view
            .axis_cache
            .as_ref()
            .is_some_and(|axis| axis.band_count() == view.model.visible.len());
        if can_update_in_place {
            let reading = view.reading_anchor(tree);
            let previous = if let Some(height) = height {
                view.row_heights.insert(key.clone(), height)
            } else {
                view.row_heights.remove(&key)
            };
            let target_height = view.effective_row_height(&key);
            if let Err(error) = view.resize_cached_row_height(&key, target_height, previous_height)
            {
                if let Some(previous) = previous {
                    view.row_heights.insert(key, previous);
                } else {
                    view.row_heights.remove(&key);
                }
                return Err(error);
            }
            let scroll_result = (|| -> Result<Option<f64>, TreeViewError> {
                let axis = view.axis_cache.as_ref().expect("in-place tree axis");
                let Some(rows) = &view.rows else {
                    return Ok(None);
                };
                let viewport = rows.viewport(tree, view.row_height);
                let scroll = reading.as_ref().map(|(reading, leading)| {
                    let index = view
                        .model
                        .get(&reading.key)
                        .and_then(|entry| entry.visible)
                        .map(|visible| visible.index);
                    reading.restore(axis, viewport.extent, index) - leading
                });
                if rows.skin.capacity.is_some() {
                    rows.plan(
                        tree,
                        &view.model,
                        axis,
                        view.row_height,
                        view.rename.as_ref(),
                        scroll,
                    )?;
                    if let Some(scroll) = scroll {
                        let reachable = viewport.reachable(scroll);
                        if reachable != scroll {
                            rows.plan(
                                tree,
                                &view.model,
                                axis,
                                view.row_height,
                                view.rename.as_ref(),
                                Some(reachable),
                            )?;
                        }
                    }
                }
                Ok(scroll)
            })();
            match scroll_result {
                Ok(scroll) => {
                    if let Some(rows) = &mut view.rows {
                        rows.pending_scroll = scroll;
                    }
                    view.invalidate_geometry();
                }
                Err(error) => {
                    let _ = view.resize_cached_row_height(&key, previous_height, target_height);
                    if let Some(previous) = previous {
                        view.row_heights.insert(key, previous);
                    } else {
                        view.row_heights.remove(&key);
                    }
                    return Err(error);
                }
            }
        } else {
            let (order, reading) = view.model_position(tree);
            let previous = if let Some(height) = height {
                view.row_heights.insert(key.clone(), height)
            } else {
                view.row_heights.remove(&key)
            };
            match view.check_model_position(tree, &view.model, &order, reading.as_ref()) {
                Ok(scroll) => {
                    view.axis_cache = None;
                    if let Some(rows) = &mut view.rows {
                        rows.pending_scroll = scroll;
                    }
                    view.invalidate_geometry();
                }
                Err(error) => {
                    if let Some(previous) = previous {
                        view.row_heights.insert(key, previous);
                    } else {
                        view.row_heights.remove(&key);
                    }
                    return Err(error);
                }
            }
        }
        self.refresh_tree_view(tree, store, id)?;
        Ok(true)
    }

    /// Filters labels while retaining ancestors, without editing the expansion state.
    pub fn set_tree_view_filter(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        query: &str,
    ) -> Result<(), TreeViewError> {
        if !self.owns(tree, store) {
            return Err(TreeViewError::Unavailable);
        }
        let view = self.tree_view_mut(id).ok_or(TreeViewError::Unavailable)?;
        let query = query.trim();
        if view.model.query != query {
            let (order, reading) = view.model_position(tree);
            let previous = std::mem::replace(&mut view.model.query, query.into());
            view.model.rebuild();
            match view.check_model_position(tree, &view.model, &order, reading.as_ref()) {
                Ok(scroll) => view.apply_model_position(tree, &order, scroll),
                Err(error) => {
                    view.model.query = previous;
                    view.model.rebuild();
                    return Err(error);
                }
            }
        }
        self.refresh_tree_view(tree, store, id)
    }

    /// Sets expansion for an enabled branch identified by its text address.
    ///
    /// Returns `true` when expansion changed and the row window was refreshed.
    /// Filtered trees and ineligible rows return `false`.
    pub fn set_tree_row_expanded(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: &str,
        expanded: bool,
    ) -> Result<bool, TreeViewError> {
        let Some(key) = RowKey::from_focus_key(key) else {
            return Ok(false);
        };
        self.set_tree_row_expanded_by_key(tree, store, id, &key, expanded)
    }

    pub(super) fn set_tree_row_expanded_by_key(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: &RowKey,
        expanded: bool,
    ) -> Result<bool, TreeViewError> {
        if !self.owns(tree, store) {
            return Err(TreeViewError::Unavailable);
        }
        let view = self.tree_view_mut(id).ok_or(TreeViewError::Unavailable)?;
        let Some(&index) = view.model.indices.get(key) else {
            return Ok(false);
        };
        let changed = !view.set_expanded(tree, &[index], expanded)?.is_empty();
        if changed {
            self.refresh_tree_view(tree, store, id)?;
        }
        Ok(changed)
    }
}
