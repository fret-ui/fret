//! Keyed changes retain arena slots. Only changed subtrees leave the presentation order.
use super::*;

/// Interaction metadata independent of a row's label and expansion state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TreeRowFlags {
    /// Hide the branch in both normal and filtered presentation without deleting it.
    pub hidden: bool,
    /// Prevent focus and selection.
    pub disabled: bool,
    /// Prevent drag and drop operations.
    pub locked: bool,
}

/// A batch is interpreted in submission order. Positions are zero-based sibling
/// offsets in the resulting list, including siblings hidden by the filter.
#[derive(Debug)]
#[non_exhaustive]
pub enum TreeDelta {
    /// Change a display label.
    Label(RowKey, SmolStr),
    /// Replace interaction flags.
    Flags(RowKey, TreeRowFlags),
    /// Insert under the parent specified by the row.
    Insert(TreeRow<RowKey>, usize),
    /// Remove the key and all descendants.
    Remove(RowKey),
    /// Reparent a subtree, preserving its internal order.
    Move(RowKey, Option<RowKey>, usize),
}

/// Work performed by a commit. Projection counts exclude offscreen rows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TreeDeltaStats {
    touched: usize,
    projected: usize,
    sibling_visits: usize,
    reindexed: usize,
    slot_validations: usize,
}
impl TreeDeltaStats {
    /// Number of unique rows directly edited, including moved or deleted descendants.
    pub fn touched(self) -> usize {
        self.touched
    }
    /// Sibling records visited while editing lists and assigning ordinals.
    pub fn sibling_visits(self) -> usize {
        self.sibling_visits
    }
    /// Preorder and visible index writes, including shifted survivors.
    pub fn reindexed(self) -> usize {
        self.reindexed
    }
    /// Resident slots checked during admission and publication.
    pub fn slot_validations(self) -> usize {
        self.slot_validations
    }
    /// Number of row templates submitted for publication.
    pub fn projected(self) -> usize {
        self.projected
    }
}

#[derive(Debug)]
enum Undo {
    Label(usize, SmolStr, u64),
    Flags(usize, TreeRowFlags),
    Insert(usize),
    Remove(usize),
    Move(usize, Option<usize>),
}

#[path = "siblings.rs"]
mod siblings;
use siblings::Siblings;

#[derive(Debug)]
enum OriginalSiblings {
    Tail(usize),
    Full(Vec<usize>),
}

#[derive(Debug, Default)]
pub(super) struct Changes {
    undo: SmallVec<[Undo; 1]>,
    touched: FxHashSet<usize>,
    relocated: FxHashSet<usize>,
    visibility: FxHashSet<usize>,
    parents: FxHashSet<Option<usize>>,
    ancestors: FxHashMap<usize, usize>,
    originals: FxHashMap<Option<usize>, OriginalSiblings>,
    pending: FxHashMap<Option<usize>, Siblings>,
    stats: TreeDeltaStats,
    flags: bool,
}
impl Changes {
    fn clear(&mut self) {
        self.undo.clear();
        self.touched.clear();
        self.relocated.clear();
        self.visibility.clear();
        self.parents.clear();
        self.ancestors.clear();
        self.originals.clear();
        self.pending.clear();
        self.flags = false;
        self.stats = TreeDeltaStats::default();
    }
}

impl Model {
    fn sibling_count(&self, parent: Option<usize>, c: &Changes) -> usize {
        c.pending.get(&parent).map_or_else(
            || self.siblings(parent).len(),
            |s| s.len(self.siblings(parent)),
        )
    }
    fn join_siblings(&mut self, parent: Option<usize>, c: &mut Changes) {
        if let Some(group) = c.pending.remove(&parent) {
            let siblings = self.siblings_mut(parent);
            let mut original = std::mem::take(siblings);
            c.stats.sibling_visits += group.drain(&original, siblings);
            match c.originals.get(&parent) {
                Some(OriginalSiblings::Full(_)) => return,
                Some(OriginalSiblings::Tail(start)) => original.truncate(*start),
                None => {}
            }
            c.originals.insert(parent, OriginalSiblings::Full(original));
        }
    }
    fn changed_subtree(&mut self, i: usize, c: &mut Changes, remove: bool) {
        let mut pending = SmallVec::<[usize; 8]>::from_slice(&[i]);
        while let Some(n) = pending.pop() {
            self.join_siblings(Some(n), c);
            if remove {
                self.indices.remove(&self.entries[n].key);
            }
            c.relocated.insert(n);
            c.stats.sibling_visits += self.entries[n].children.len();
            pending.extend_from_slice(&self.entries[n].children);
        }
    }
    fn index(&self, key: &RowKey) -> Result<usize, TreeViewError> {
        self.indices
            .get(key)
            .copied()
            .ok_or_else(|| TreeViewError::MissingRow(key.clone()))
    }
    fn parent_index(&self, key: Option<RowKey>) -> Result<Option<usize>, TreeViewError> {
        key.map(|k| {
            self.indices
                .get(&k)
                .copied()
                .ok_or(TreeViewError::MissingParent(k))
        })
        .transpose()
    }
    fn siblings(&self, parent: Option<usize>) -> &[usize] {
        parent.map_or(&self.roots, |i| &self.entries[i].children)
    }
    fn siblings_mut(&mut self, parent: Option<usize>) -> &mut Vec<usize> {
        match parent {
            Some(i) => &mut self.entries[i].children,
            None => &mut self.roots,
        }
    }
    fn flags(&self, i: usize) -> TreeRowFlags {
        let entry = &self.entries[i];
        TreeRowFlags {
            hidden: entry.hidden,
            disabled: entry.row.disabled,
            locked: self.locked_rows.contains(&entry.key),
        }
    }
    fn set_flags(&mut self, i: usize, flags: TreeRowFlags, c: &mut Changes) {
        let TreeRowFlags {
            hidden,
            disabled,
            locked,
        } = flags;
        let entry = &mut self.entries[i];
        if entry.hidden != hidden {
            entry.hidden = hidden;
            entry.kept = !hidden && (self.query.is_empty() || entry.matches != 0 || entry.pinned);
            let delta = if hidden {
                -(entry.matches as isize)
            } else {
                entry.matches as isize
            };
            let parent = entry.parent;
            c.parents.insert(parent);
            self.changed_visibility(i, c);
            self.adjust(parent, 0, delta, c);
        }
        self.entries[i].row.disabled = disabled;
        let entry = &self.entries[i];
        if locked {
            self.locked_rows.insert(entry.key.clone());
        } else {
            self.locked_rows.remove(&entry.key);
        }
    }
    fn changed_visibility(&mut self, i: usize, c: &mut Changes) {
        let mut pending = SmallVec::<[usize; 8]>::from_slice(&[i]);
        while let Some(n) = pending.pop() {
            self.join_siblings(Some(n), c);
            c.visibility.insert(n);
            c.stats.sibling_visits += self.entries[n].children.len();
            pending.extend_from_slice(&self.entries[n].children);
        }
    }
    fn subtree(&self, i: usize) -> SmallVec<[usize; 8]> {
        let mut result = SmallVec::new();
        let mut pending = SmallVec::<[usize; 8]>::from_slice(&[i]);
        while let Some(n) = pending.pop() {
            result.push(n);
            pending.extend(self.entries[n].children.iter().rev().copied());
        }
        result
    }
    // Match counts include the node itself. Removing the last matching descendant
    // can therefore retire an entire ancestor chain without rescanning its siblings.
    fn adjust(
        &mut self,
        mut parent: Option<usize>,
        length: isize,
        mut matches: isize,
        c: &mut Changes,
    ) {
        while let Some(i) = parent {
            let e = &mut self.entries[i];
            c.ancestors
                .entry(i)
                .or_insert_with(|| e.preorder.saturating_add(e.subtree_len));
            e.subtree_len = e.subtree_len.checked_add_signed(length).unwrap();
            e.matches = e.matches.checked_add_signed(matches).unwrap();

            if e.hidden {
                matches = 0;
            }
            let kept = !e.hidden && (self.query.is_empty() || e.matches != 0 || e.pinned);
            if e.kept != kept {
                e.kept = kept;
                c.visibility.insert(i);
                c.parents.insert(e.parent);
            }
            parent = e.parent;
        }
    }
    fn label(&mut self, i: usize, label: SmolStr, revision: u64, c: &mut Changes) {
        let e = &mut self.entries[i];
        e.row.label = label;
        e.name_revision = revision;
        if self.query.is_empty() {
            return;
        }
        let matched = fuzzy_match(&e.row.label, &self.query);
        let delta = matched.is_some() as isize - e.matched.is_some() as isize;
        e.matched = matched;
        if delta != 0 {
            self.adjust(Some(i), 0, delta, c);
        }
    }
    fn detach(&mut self, i: usize, c: &mut Changes) -> Option<usize> {
        let e = &self.entries[i];
        let (parent, length, matches) = (
            e.parent,
            e.subtree_len,
            if e.hidden { 0 } else { e.matches },
        );
        c.pending.entry(parent).or_default().remove(i);
        c.stats.sibling_visits += 1;
        c.parents.insert(parent);
        self.adjust(parent, -(length as isize), -(matches as isize), c);
        parent
    }
    fn attach(&mut self, i: usize, parent: Option<usize>, pos: usize, c: &mut Changes) {
        let append = pos == self.siblings(parent).len() && !c.pending.contains_key(&parent);
        if append {
            c.originals
                .entry(parent)
                .or_insert(OriginalSiblings::Tail(pos));
            self.siblings_mut(parent).push(i);
            c.stats.sibling_visits += 1;
        } else {
            c.parents.insert(parent);
            c.stats.sibling_visits +=
                c.pending
                    .entry(parent)
                    .or_default()
                    .insert(self.siblings(parent), pos, i);
        }
        let key = parent.map(|p| self.entries[p].row.key.clone());
        let e = &mut self.entries[i];
        e.parent = parent;
        e.row.parent = key;
        let (length, matches) = (e.subtree_len, if e.hidden { 0 } else { e.matches });
        if append && e.kept {
            self.count_sibling(i);
        }
        self.adjust(parent, length as isize, matches as isize, c);
    }
    fn release(&mut self, i: usize) {
        let e = &mut self.entries[i];
        e.children = Vec::new();
        e.matched = None;
        e.row = TreeRow::new("", "");
        e.key = RowKey::from("");
        self.free.push(i);
    }
    fn apply(&mut self, d: TreeDelta, c: &mut Changes) -> Result<(), TreeViewError> {
        let undo = match d {
            TreeDelta::Label(key, label) => {
                let i = self.index(&key)?;
                let e = &self.entries[i];
                if label == e.row.label {
                    return Ok(());
                }
                let undo = Undo::Label(i, e.row.label.clone(), e.name_revision);
                self.label(i, label, e.name_revision.wrapping_add(1), c);
                c.touched.insert(i);
                undo
            }
            TreeDelta::Flags(key, flags) => {
                let i = self.index(&key)?;
                let previous = self.flags(i);
                if previous == flags {
                    return Ok(());
                }
                self.set_flags(i, flags, c);
                c.flags = true;
                c.touched.insert(i);
                Undo::Flags(i, previous)
            }
            TreeDelta::Insert(row, pos) => {
                if self.indices.contains_key(&row.key) {
                    return Err(TreeViewError::DuplicateKey(row.key));
                }
                let parent = self.parent_index(row.parent)?;
                if pos > self.sibling_count(parent, c) {
                    return Err(TreeViewError::InvalidPosition(pos));
                }
                let key = row.key;
                let matched = (!self.query.is_empty())
                    .then(|| fuzzy_match(&row.label, &self.query))
                    .flatten();
                self.next_identity = self
                    .next_identity
                    .checked_add(1)
                    .ok_or(TreeViewError::Unavailable)?;
                let e = Entry {
                    identity_generation: self.next_identity,
                    kept_children: 0,
                    kept_before: 0,
                    pinned: false,
                    row: TreeRow {
                        key: key.focus_key(),
                        parent: None,
                        expanded: row.expanded,
                        disabled: row.disabled,
                        label: row.label,
                    },
                    key: key.clone(),
                    name_revision: 0,
                    parent: None,
                    children: Vec::new(),
                    depth: 0,
                    preorder: usize::MAX,
                    subtree_len: 1,
                    matches: usize::from(matched.is_some()),
                    hidden: false,
                    kept: self.query.is_empty() || matched.is_some(),
                    matched,
                    visible: None,
                };
                let i = if let Some(i) = self.free.pop() {
                    self.entries[i] = e;
                    i
                } else {
                    self.entries.push(e);
                    self.entries.len() - 1
                };
                self.indices.insert(key, i);
                self.attach(i, parent, pos, c);
                c.relocated.insert(i);
                Undo::Insert(i)
            }
            TreeDelta::Remove(key) => {
                let i = self.index(&key)?;
                self.detach(i, c);
                self.changed_subtree(i, c, true);
                Undo::Remove(i)
            }
            TreeDelta::Move(key, parent, pos) => {
                let i = self.index(&key)?;
                let parent = self.parent_index(parent)?;
                if successors(parent, |&p| self.entries[p].parent).any(|p| p == i) {
                    return Err(TreeViewError::Cycle);
                }
                let same = self.entries[i].parent == parent;
                if pos > self.sibling_count(parent, c) - usize::from(same) {
                    return Err(TreeViewError::InvalidPosition(pos));
                }
                let old = self.detach(i, c);
                self.attach(i, parent, pos, c);
                self.changed_subtree(i, c, false);
                Undo::Move(i, old)
            }
        };
        c.undo.push(undo);
        Ok(())
    }
    fn rollback(&mut self, c: &mut Changes, pin: Option<usize>) {
        for (parent, original) in c.originals.drain() {
            match original {
                OriginalSiblings::Tail(start) => self.siblings_mut(parent).truncate(start),
                OriginalSiblings::Full(rows) => *self.siblings_mut(parent) = rows,
            }
        }
        while let Some(undo) = c.undo.pop() {
            match undo {
                Undo::Label(i, label, revision) => {
                    self.entries[i].row.label = label;
                    self.entries[i].name_revision = revision;
                }
                Undo::Flags(
                    i,
                    TreeRowFlags {
                        hidden,
                        disabled,
                        locked,
                    },
                ) => {
                    let e = &mut self.entries[i];
                    e.hidden = hidden;
                    e.row.disabled = disabled;
                    if locked {
                        self.locked_rows.insert(e.key.clone());
                    } else {
                        self.locked_rows.remove(&e.key);
                    }
                }
                Undo::Insert(i) => {
                    self.release(i);
                }
                Undo::Remove(i) => {
                    debug_assert!(c.relocated.contains(&i));
                }
                Undo::Move(i, parent) => {
                    self.entries[i].parent = parent;
                    self.entries[i].row.parent = parent.map(|p| self.entries[p].row.key.clone());
                }
            }
        }
        self.draft_pin = pin;
        self.recover_order();
        self.indices.clear();
        for &i in &self.preorder {
            self.indices.insert(self.entries[i].key.clone(), i);
            self.entries[i].subtree_len = 1;
        }
        for &i in self.preorder.iter().rev() {
            if let Some(p) = self.entries[i].parent {
                self.entries[p].subtree_len += self.entries[i].subtree_len;
            }
        }
    }

    fn live(&self, i: usize) -> bool {
        self.indices.get(&self.entries[i].key) == Some(&i)
    }

    // Anchor runs at the next unaffected sibling (or the old subtree boundary).
    // Merge the affected suffix once, even for alternating deletes and moves.
    fn reorder(&mut self, c: &mut Changes) {
        if c.relocated.is_empty() {
            return;
        }
        let mut runs = Vec::new();
        for (&parent, original) in &c.originals {
            if parent.is_some_and(|p| c.relocated.contains(&p)) {
                continue;
            }
            let depth = parent.map_or(0, |p| self.entries[p].depth + 1);
            let end = parent.map_or(self.preorder.len(), |p| c.ancestors[&p]);
            let mut run = Vec::new();
            let start = match original {
                OriginalSiblings::Tail(start) => *start,
                OriginalSiblings::Full(_) => 0,
            };
            let siblings = &self.siblings(parent)[start..];
            c.stats.sibling_visits += siblings.len();
            for &i in siblings {
                if c.relocated.contains(&i) {
                    let subtree = self.subtree(i);
                    c.stats.sibling_visits += subtree.len() - 1;
                    run.extend(subtree);
                } else if !run.is_empty() {
                    runs.push((self.entries[i].preorder, depth, std::mem::take(&mut run)));
                }
            }
            if !run.is_empty() {
                runs.push((end, depth, run));
            }
        }
        runs.sort_unstable_by_key(|(pos, depth, _)| (*pos, std::cmp::Reverse(*depth)));
        let start = c
            .relocated
            .iter()
            .map(|&i| self.entries[i].preorder)
            .chain(runs.first().map(|r| r.0))
            .min()
            .unwrap_or(self.preorder.len())
            .min(self.preorder.len());
        let mut runs = runs.into_iter().peekable();
        let mut merged = Vec::with_capacity(self.preorder.len() - start);
        for (offset, &i) in self.preorder[start..].iter().enumerate() {
            while runs.peek().is_some_and(|r| r.0 == start + offset) {
                merged.extend(runs.next().unwrap().2);
            }
            if !c.relocated.contains(&i) {
                merged.push(i);
            }
        }
        for (_, _, run) in runs {
            merged.extend(run);
        }
        self.preorder.truncate(start);
        self.preorder.extend(merged);
        c.stats.reindexed += self.preorder.len() - start;
        for (offset, &i) in self.preorder[start..].iter().enumerate() {
            self.entries[i].preorder = start + offset;
            self.entries[i].depth = self.entries[i]
                .parent
                .map_or(0, |p| self.entries[p].depth + 1);
        }
    }

    pub(super) fn open(&self, i: usize) -> bool {
        !self.query.is_empty()
            || self.entries[i].row.expanded
            || (self.entries[i].pinned && self.draft_pin != Some(i))
    }

    fn will_show(&self, i: usize) -> bool {
        self.live(i)
            && self.entries[i].kept
            && successors(self.entries[i].parent, |&p| self.entries[p].parent)
                .all(|p| self.entries[p].kept && self.open(p))
    }

    fn reconcile(&mut self, c: &mut Changes) {
        self.reorder(c);
        c.visibility.extend(&c.relocated);
        if c.visibility.is_empty() {
            return;
        }
        let mut start = self.visible.len();
        let mut first = self.preorder.len();
        for &i in &c.visibility {
            if let Some(v) = self.entries[i].visible.take() {
                start = start.min(v.index);
            }
            if self.live(i) {
                first = first.min(self.entries[i].preorder);
            }
        }
        if first < self.preorder.len() {
            start = self.visible[..start].partition_point(|&i| self.entries[i].preorder < first);
        }
        let from = if start == self.visible.len() {
            first
        } else if start == 0 {
            0
        } else {
            self.entries[self.visible[start - 1]].preorder + 1
        };
        self.visible.truncate(start);
        let mut pos = from;
        while pos < self.preorder.len() {
            let i = self.preorder[pos];
            let e = &self.entries[i];
            if !e.kept
                || e.parent
                    .is_some_and(|p| self.entries[p].visible.is_none() || !self.open(p))
            {
                pos += e.subtree_len;
                continue;
            }
            let expanded = self.open(i);
            self.entries[i]
                .visible
                .get_or_insert(Visible { index: 0, end: 1 });
            self.visible.push(i);
            pos += if expanded {
                1
            } else {
                self.entries[i].subtree_len
            };
        }
        c.stats.reindexed += self.visible.len() - start;
        for (offset, &i) in self.visible[start..].iter().enumerate() {
            let v = self.entries[i].visible.as_mut().unwrap();
            v.end = start + offset + (v.end - v.index);
            v.index = start + offset;
        }
        for &i in c.ancestors.keys().chain(&c.visibility) {
            let e = &self.entries[i];
            if let Some(v) = e.visible {
                let limit = e.preorder + e.subtree_len;
                let end = v.index
                    + self.visible[v.index..]
                        .partition_point(|&n| self.entries[n].preorder < limit);
                self.entries[i].visible = Some(Visible { end, ..v });
            }
        }
        for &parent in &c.parents {
            match parent {
                Some(index) => self.entries[index].kept_children = 0,
                None => self.kept_roots = 0,
            }
            let len = self.siblings(parent).len();
            c.stats.sibling_visits += len;
            for offset in 0..len {
                let index = self.siblings(parent)[offset];
                if self.entries[index].kept {
                    self.count_sibling(index);
                }
            }
        }
    }
}

impl TreeView {
    // Pinning is a presentation override. Match counts always describe the
    // host's labels, even when an edit crosses a hidden or collapsed branch.
    fn update_pin(&mut self, old: &[usize], c: &mut Changes) {
        let model = &mut self.model;
        let next = self.rename.as_ref().and_then(|rename| {
            let &i = model.indices.get(&rename.key)?;
            let e = &model.entries[i];
            if e.identity_generation != rename.identity_generation || e.row.disabled || e.hidden {
                return None;
            }
            let mut needed = !model.query.is_empty() && e.matches == 0;
            for p in successors(e.parent, |&p| model.entries[p].parent) {
                if model.entries[p].hidden {
                    return None;
                }
                needed |= model.query.is_empty() && !model.entries[p].row.expanded;
            }
            needed.then_some(i)
        });
        model.draft_pin = next;
        for &i in old {
            model.entries[i].pinned = false;
        }
        let chain: SmallVec<[_; 8]> = successors(next, |&p| model.entries[p].parent).collect();
        for &i in &chain {
            model.entries[i].pinned = true;
        }
        for &i in old.iter().chain(&chain) {
            let e = &mut model.entries[i];
            e.kept = !e.hidden && (model.query.is_empty() || e.matches != 0 || e.pinned);
            c.parents.insert(e.parent);
            c.visibility.insert(i);
            if model.query.is_empty() && !e.row.expanded {
                model.changed_visibility(i, c);
            }
        }
    }

    fn pin_chain(&self) -> SmallVec<[usize; 8]> {
        successors(self.model.draft_pin, |&i| self.model.entries[i].parent).collect()
    }

    fn endpoints(&self) -> SmallVec<[(RowKey, usize); 8]> {
        self.focus_requests
            .cursors()
            .map(|(_, key)| key)
            .chain(
                self.selection
                    .cursors()
                    .chain(self.pending_cursor.iter().map(|(_, cursor)| cursor))
                    .flat_map(|cursor| cursor.anchor().into_iter().chain(cursor.range_head())),
            )
            .filter_map(|key| Some((key.clone(), self.model.get(key)?.visible?.index)))
            .collect()
    }

    // The arena still holds the previous visible order. Search outwards only
    // for lost endpoints, keeping one preferred survivor per seat endpoint.
    fn neighbors(
        &self,
        endpoints: &[(RowKey, usize)],
        reading: &mut Option<(ReadingAnchor<RowKey>, f64)>,
    ) -> SmallVec<[RowKey; 16]> {
        let model = &self.model;
        let nearest = |index: usize, enabled: bool| {
            (0..model.visible.len())
                .flat_map(|d| [index.checked_add(d), index.checked_sub(d)])
                .flatten()
                .filter_map(|pos| model.visible.get(pos))
                .copied()
                .find(|&i| (!enabled || !model.entries[i].row.disabled) && model.will_show(i))
                .map(|i| model.entries[i].key.clone())
        };
        if let Some((anchor, _)) = reading
            && !anchor.at_tail()
            && let Some(key) = nearest(anchor.index(), false)
        {
            *anchor = ReadingAnchor::new(
                key,
                anchor.index(),
                anchor.within_row_offset(),
                anchor.at_tail(),
            );
        }
        let mut order = SmallVec::new();
        for (key, index) in endpoints {
            if let Some(next) = nearest(*index, true)
                && next != *key
            {
                order.push(key.clone());
                order.push(next);
            }
        }
        order
    }

    pub(in crate::runtime::tree_view) fn release_draft_pin(&mut self, tree: &UiTree) {
        if self.model.draft_pin.is_some() {
            let mut reading = self.reading_anchor(tree);
            let endpoints = self.endpoints();
            let mut c = Changes::default();
            self.update_pin(&self.pin_chain(), &mut c);
            let order = self.neighbors(&endpoints, &mut reading);
            self.model.reconcile(&mut c);
            let scroll = self
                .check_model_position(tree, &self.model, &order, reading.as_ref())
                .ok()
                .flatten();
            self.apply_model_position(tree, &order, scroll);
        }
    }

    /// Reads metadata even if the row is filtered out.
    pub fn row_flags(&self, key: &RowKey) -> Option<TreeRowFlags> {
        Some(self.model.flags(*self.model.indices.get(key)?))
    }

    fn validations(&self) -> usize {
        self.rows
            .as_ref()
            .map_or(0, |rows| rows.pool.slot_validations())
    }

    fn publish_label(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        i: usize,
    ) -> Result<usize, TreeViewError> {
        let e = &self.model.entries[i];
        let Some(rows) = &mut self.rows else {
            return Ok(0);
        };
        let live = rows.live.get(&e.key).copied();
        if let Some(parts) = live {
            let previous_parts = rows
                .pool
                .row_mount(&e.key)
                .map(|mount| row_pool::project_label_parts(mount, store, &e.row.label))
                .unwrap_or_default();
            if let Err(error) = rows.pool.publish_row_field(
                tree,
                store,
                &e.key,
                1,
                UiValue::from(e.row.label.as_str()),
            ) {
                for (path, old) in previous_parts {
                    let _ = store.set(path, old);
                }
                return Err(error.into());
            }
            if let Some(mut semantics) = tree.control_semantics(parts.item).cloned() {
                semantics.label = Some(e.row.label.clone());
                tree.set_control_semantics(parts.item, Some(semantics));
            }
        }
        if let Some(sticky) = &mut rows.sticky
            && sticky.key == e.row.key
        {
            sticky.label = e.row.label.clone();
        }
        Ok(usize::from(live.is_some()))
    }

    fn publish_delta_window(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        scroll: Option<f64>,
    ) -> Result<SmallVec<[NodeId; 32]>, TreeViewError> {
        let axis = self.axis_for(&self.model)?;
        let Some(rows) = &mut self.rows else {
            return Ok(SmallVec::new());
        };
        let previous = rows.by_node.keys().copied().collect();
        let pending = rows.pending_scroll;
        let dirty = rows.dirty;
        rows.dirty = true;
        rows.pending_scroll = self
            .focus_requests
            .iter()
            .filter(|request| request.is_current(tree, root))
            .find_map(|request| self.model.focus_index(&request.key))
            .and_then(|index| rows.reveal_offset(tree, &self.model, &axis, self.row_height, index))
            .or(scroll);
        if let Err(error) = rows.sync(
            tree,
            store,
            &self.model,
            &axis,
            super::row_pool::RowLayoutSpec {
                row_height: self.row_height,
                indentation: self.indentation,
                variable_row_height: self.variable_row_height,
            },
            &self.row_heights,
            self.rename.as_ref(),
        ) {
            rows.dirty = dirty;
            rows.pending_scroll = pending;
            return Err(error);
        }
        Ok(previous)
    }
}

impl BaseRuntime {
    /// Commit in submission order. Keep the journal until the actual row window
    /// accepts all new values, occupants and template reservations.
    pub fn commit_tree_deltas(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        deltas: impl IntoIterator<Item = TreeDelta>,
    ) -> Result<TreeDeltaStats, TreeViewError> {
        if !self.owns(tree, store) {
            return Err(TreeViewError::Unavailable);
        }
        let root = self.state(id).ok_or(TreeViewError::Unavailable)?.root;
        let view = self.tree_view_mut(id).ok_or(TreeViewError::Unavailable)?;
        let validations = view.validations();
        let mut deltas = deltas.into_iter().peekable();
        let Some(first) = deltas.next() else {
            return Ok(TreeDeltaStats::default());
        };
        // The common leaf path needs only one stack undo record and no window plan.
        if let TreeDelta::Label(key, label) = &first
            && deltas.peek().is_none()
            && view.model.query.is_empty()
        {
            let i = view.model.index(key)?;
            let entry = &mut view.model.entries[i];
            if entry.row.label == *label {
                return Ok(TreeDeltaStats::default());
            }
            let old = std::mem::replace(&mut entry.row.label, label.clone());
            let projected = match view.publish_label(tree, store, i) {
                Ok(count) => count,
                Err(error) => {
                    view.model.entries[i].row.label = old;
                    return Err(error);
                }
            };
            let entry = &mut view.model.entries[i];
            entry.name_revision = entry.name_revision.wrapping_add(1);
            return Ok(TreeDeltaStats {
                touched: 1,
                projected,
                slot_validations: view.validations().wrapping_sub(validations),
                ..Default::default()
            });
        }
        if let TreeDelta::Flags(key, flags) = &first
            && deltas.peek().is_none()
        {
            let i = view.model.index(key)?;
            let previous = view.model.flags(i);
            if previous == *flags {
                return Ok(TreeDeltaStats::default());
            }
            if previous.hidden == flags.hidden && previous.disabled == flags.disabled {
                // A lock-only change never rebinds a slot or writes a row field.
                view.model.set_flags(i, *flags, &mut Changes::default());
                if let Some(rows) = &view.rows {
                    rows.register_drop_targets(tree, &view.model);
                }
                if self.update_tree_hover(tree, id, None) {
                    self.project(tree, id);
                }
                return Ok(TreeDeltaStats {
                    touched: 1,
                    ..Default::default()
                });
            }
        }
        let mut c = std::mem::take(&mut *view.model.changes);
        let pin = view.model.draft_pin;
        let chain = view.pin_chain();
        let mut reading = view.reading_anchor(tree);
        let endpoints = view.endpoints();
        let result: Result<_, TreeViewError> = (|| {
            for d in std::iter::once(first).chain(deltas) {
                view.model.apply(d, &mut c)?;
            }
            if c.undo.is_empty() {
                return Ok(None);
            }
            c.touched.extend(&c.relocated);
            c.stats.touched = c.touched.len();
            for parent in c.pending.keys().copied().collect::<SmallVec<[_; 4]>>() {
                view.model.join_siblings(parent, &mut c);
            }
            view.update_pin(&chain, &mut c);
            if c.relocated.is_empty() && c.visibility.is_empty() && !c.flags && c.touched.len() == 1
            {
                c.stats.projected =
                    view.publish_label(tree, store, *c.touched.iter().next().unwrap())?;
                return Ok(None);
            }
            let order = view.neighbors(&endpoints, &mut reading);
            view.model.reconcile(&mut c);
            let scroll = view.check_model_position(tree, &view.model, &order, reading.as_ref())?;
            let previous = view.publish_delta_window(tree, store, root, scroll)?;
            for &i in &c.relocated {
                if !view.model.live(i) {
                    let key = &view.model.entries[i].key;
                    if !view.model.indices.contains_key(key) {
                        view.row_heights.remove(key);
                    }
                    view.model.release(i);
                }
            }
            let pending = view.rows.as_ref().and_then(|rows| rows.pending_scroll);
            view.apply_model_position(tree, &order, pending);
            if let Some(rows) = &mut view.rows {
                rows.dirty = false;
                c.stats.projected = rows.live.len();
            }
            Ok(Some(previous))
        })();
        if result.is_err() && !c.undo.is_empty() {
            view.model.rollback(&mut c, pin);
        }
        c.stats.slot_validations = view.validations().wrapping_sub(validations);
        let stats = c.stats;
        c.clear();
        *view.model.changes = c;
        if let Some(previous) = result? {
            self.finish_tree_refresh(tree, store, id, Some(previous))?;
        }
        Ok(stats)
    }

    /// Update only the addressed row if filter membership is unchanged.
    pub fn update_row_label(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: impl Into<RowKey>,
        label: impl Into<SmolStr>,
    ) -> Result<TreeDeltaStats, TreeViewError> {
        self.commit_tree_deltas(
            tree,
            store,
            id,
            [TreeDelta::Label(key.into(), label.into())],
        )
    }
    /// Set focus and drag eligibility for one row.
    pub fn update_row_flags(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: impl Into<RowKey>,
        flags: TreeRowFlags,
    ) -> Result<TreeDeltaStats, TreeViewError> {
        self.commit_tree_deltas(tree, store, id, [TreeDelta::Flags(key.into(), flags)])
    }
    /// Insert at a zero-based logical sibling position.
    pub fn insert_row(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        row: TreeRow<RowKey>,
        position: usize,
    ) -> Result<TreeDeltaStats, TreeViewError> {
        self.commit_tree_deltas(tree, store, id, [TreeDelta::Insert(row, position)])
    }
    /// Remove a row and all descendants.
    pub fn remove_subtree(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: impl Into<RowKey>,
    ) -> Result<TreeDeltaStats, TreeViewError> {
        self.commit_tree_deltas(tree, store, id, [TreeDelta::Remove(key.into())])
    }
    /// Move a subtree to a final sibling position under a new parent or the root.
    pub fn move_subtree(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        key: impl Into<RowKey>,
        destination: (Option<RowKey>, usize),
    ) -> Result<TreeDeltaStats, TreeViewError> {
        self.commit_tree_deltas(
            tree,
            store,
            id,
            [TreeDelta::Move(key.into(), destination.0, destination.1)],
        )
    }
}
