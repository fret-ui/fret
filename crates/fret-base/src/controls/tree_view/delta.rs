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
}
impl TreeDeltaStats {
    /// Number of unique rows directly edited, including moved or deleted descendants.
    pub fn touched(self) -> usize {
        self.touched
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
    Remove(usize, Option<usize>, usize),
    Move(usize, Option<usize>, usize),
}

#[derive(Default)]
struct Changes {
    undo: Vec<Undo>,
    touched: FxHashSet<usize>,
    relocated: FxHashSet<usize>,
    visibility: FxHashSet<usize>,
    parents: FxHashSet<Option<usize>>,
    ancestors: FxHashMap<usize, usize>,
    flags: bool,
}

impl Model {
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
        let entry = &mut self.entries[i];
        if entry.hidden != flags.hidden {
            entry.hidden = flags.hidden;
            entry.kept = !flags.hidden && (self.query.is_empty() || entry.matches != 0);
            let delta = if flags.hidden {
                -(entry.matches as isize)
            } else {
                entry.matches as isize
            };
            let parent = entry.parent;
            c.parents.insert(parent);
            c.visibility.extend(self.subtree(i));
            self.adjust(parent, 0, delta, c);
        }
        self.entries[i].row.disabled = flags.disabled;
        let entry = &self.entries[i];
        if flags.locked {
            self.locked_rows.insert(entry.key.clone());
        } else {
            self.locked_rows.remove(&entry.key);
        }
    }
    fn subtree(&self, i: usize) -> Vec<usize> {
        let mut result = Vec::new();
        let mut pending = vec![i];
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
            let kept = !e.hidden && (self.query.is_empty() || e.matches != 0);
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
    fn detach(&mut self, i: usize, c: &mut Changes) -> (Option<usize>, usize) {
        let e = &self.entries[i];
        let (parent, length, matches) = (
            e.parent,
            e.subtree_len,
            if e.hidden { 0 } else { e.matches },
        );
        let siblings = self.siblings_mut(parent);
        let pos = siblings.iter().position(|&n| n == i).unwrap();
        siblings.remove(pos);
        c.parents.insert(parent);
        self.adjust(parent, -(length as isize), -(matches as isize), c);
        (parent, pos)
    }
    fn attach(&mut self, i: usize, parent: Option<usize>, pos: usize, c: &mut Changes) {
        self.siblings_mut(parent).insert(pos, i);
        let key = parent.map(|p| self.entries[p].row.key.clone());
        let e = &mut self.entries[i];
        e.parent = parent;
        e.row.parent = key;
        let (length, matches) = (e.subtree_len, if e.hidden { 0 } else { e.matches });
        c.parents.insert(parent);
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
                if pos > self.siblings(parent).len() {
                    return Err(TreeViewError::InvalidPosition(pos));
                }
                let key = row.key;
                let matched = (!self.query.is_empty())
                    .then(|| fuzzy_match(&row.label, &self.query))
                    .flatten();
                let e = Entry {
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
                let (parent, pos) = self.detach(i, c);
                for n in self.subtree(i) {
                    self.indices.remove(&self.entries[n].key);
                    c.relocated.insert(n);
                }
                Undo::Remove(i, parent, pos)
            }
            TreeDelta::Move(key, parent, pos) => {
                let i = self.index(&key)?;
                let parent = self.parent_index(parent)?;
                if successors(parent, |&p| self.entries[p].parent).any(|p| p == i) {
                    return Err(TreeViewError::Cycle);
                }
                let same = self.entries[i].parent == parent;
                if pos > self.siblings(parent).len() - usize::from(same) {
                    return Err(TreeViewError::InvalidPosition(pos));
                }
                let (old, offset) = self.detach(i, c);
                self.attach(i, parent, pos, c);
                c.relocated.extend(self.subtree(i));
                Undo::Move(i, old, offset)
            }
        };
        c.undo.push(undo);
        Ok(())
    }
    fn rollback(&mut self, c: &mut Changes) {
        while let Some(undo) = c.undo.pop() {
            match undo {
                Undo::Label(i, label, revision) => self.label(i, label, revision, c),
                Undo::Flags(i, flags) => self.set_flags(i, flags, c),
                Undo::Insert(i) => {
                    self.detach(i, c);
                    self.indices.remove(&self.entries[i].key);
                    self.release(i);
                }
                Undo::Remove(i, parent, pos) => {
                    self.attach(i, parent, pos, c);
                    for n in self.subtree(i) {
                        self.indices.insert(self.entries[n].key.clone(), n);
                    }
                }
                Undo::Move(i, parent, pos) => {
                    self.detach(i, c);
                    self.attach(i, parent, pos, c);
                }
            }
        }
    }
}

impl Model {
    fn live(&self, i: usize) -> bool {
        self.indices.get(&self.entries[i].key) == Some(&i)
    }

    // Anchor runs at the next unaffected sibling (or the old subtree boundary).
    // Applying splices backwards keeps all old offsets valid throughout the batch.
    fn reorder(&mut self, c: &Changes) {
        if c.relocated.is_empty() {
            return;
        }
        let mut runs = Vec::new();
        for &parent in &c.parents {
            if parent.is_some_and(|p| c.relocated.contains(&p)) {
                continue;
            }
            let depth = parent.map_or(0, |p| self.entries[p].depth + 1);
            let end = parent.map_or(self.preorder.len(), |p| c.ancestors[&p]);
            let mut run = Vec::new();
            for &i in self.siblings(parent) {
                if c.relocated.contains(&i) {
                    run.extend(self.subtree(i));
                } else if !run.is_empty() {
                    runs.push((self.entries[i].preorder, depth, std::mem::take(&mut run)));
                }
            }
            if !run.is_empty() {
                runs.push((end, depth, run));
            }
        }
        let mut old: Vec<_> = c
            .relocated
            .iter()
            .map(|&i| self.entries[i].preorder)
            .filter(|&pos| pos != usize::MAX)
            .collect();
        old.sort_unstable();
        runs.sort_unstable_by_key(|(pos, depth, _)| (*pos, std::cmp::Reverse(*depth)));
        let mut start = self.preorder.len();
        while !runs.is_empty() || !old.is_empty() {
            let pos = runs.last().map(|x| x.0).max(old.last().copied()).unwrap();
            let remove = usize::from(old.last() == Some(&pos));
            if remove != 0 {
                old.pop();
            }
            let insert = if runs.last().is_some_and(|x| x.0 == pos) {
                runs.pop().unwrap().2
            } else {
                Vec::new()
            };
            let mut first = pos;
            if remove != 0 && insert.is_empty() {
                while old
                    .last()
                    .is_some_and(|&n| n + 1 == first && runs.last().is_none_or(|r| r.0 < n))
                {
                    first = old.pop().unwrap();
                }
            }
            self.preorder.splice(first..pos + remove, insert);
            start = first;
        }
        for (offset, &i) in self.preorder[start..].iter().enumerate() {
            self.entries[i].preorder = start + offset;
            self.entries[i].depth = self.entries[i]
                .parent
                .map_or(0, |p| self.entries[p].depth + 1);
        }
    }

    fn reconcile(&mut self, c: &mut Changes) {
        self.reorder(c);
        c.visibility.extend(&c.relocated);
        let mut old = Vec::new();
        let mut new = Vec::new();
        for &i in &c.visibility {
            if let Some(v) = self.entries[i].visible.take() {
                old.push(v.index);
            }
            if self.live(i) && self.entries[i].kept {
                new.push(i);
            }
        }
        old.sort_unstable();
        let mut start = old.first().copied().unwrap_or(self.visible.len());
        while let Some(last) = old.pop() {
            let mut first = last;
            while old.last().is_some_and(|&pos| pos + 1 == first) {
                first = old.pop().unwrap();
            }
            self.visible.drain(first..=last);
        }
        new.sort_unstable_by_key(|&i| self.entries[i].preorder);
        let mut run = Vec::new();
        let mut at = 0;
        for i in new {
            let e = &self.entries[i];
            if e.parent.is_some_and(|p| {
                self.entries[p].visible.is_none()
                    || (self.query.is_empty() && !self.entries[p].row.expanded)
            }) {
                continue;
            }
            let pos = self
                .visible
                .partition_point(|&n| self.entries[n].preorder < e.preorder);
            if !run.is_empty() && pos != at {
                let next = pos + run.len();
                self.visible.splice(at..at, run.drain(..));
                at = next;
            } else if run.is_empty() {
                at = pos;
            }
            run.push(i);
            self.entries[i].visible = Some(Visible {
                index: 0,
                end: 1,
                position: 1,
                size: 1,
            });
            start = start.min(at);
            c.parents.insert(self.entries[i].parent);
        }
        self.visible.splice(at..at, run);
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
        // Only sibling groups that gained or lost members need new ARIA ordinals.
        for &p in &c.parents {
            let range = if let Some(parent) = p {
                let Some(v) = self.entries[parent].visible else {
                    continue;
                };
                v.index + 1..v.end
            } else {
                0..self.visible.len()
            };
            let mut siblings = Vec::new();
            let mut pos = range.start;
            while pos < range.end {
                let i = self.visible[pos];
                siblings.push(i);
                pos = self.entries[i].visible.unwrap().end;
            }
            let size = siblings.len();
            for (position, i) in siblings.into_iter().enumerate() {
                if let Some(v) = &mut self.entries[i].visible {
                    v.position = position + 1;
                    v.size = size;
                }
            }
        }
    }
}

impl TreeView {
    // If a filter delta would hide the edited item, keep its ancestry as a
    // temporary extra match. Do not overwrite fuzzy match spans or draft text.
    pub(in crate::runtime::tree_view) fn release_draft_pin(&mut self, tree: &UiTree) {
        if let Some(i) = self.model.draft_pin.take() {
            let reading = self.reading_anchor(tree);
            let mut c = Changes::default();
            self.model.adjust(Some(i), 0, -1, &mut c);
            self.model.reconcile(&mut c);
            let scroll = self
                .check_model_position(tree, &self.model, &[], reading.as_ref())
                .ok()
                .flatten();
            self.apply_model_position(tree, &[], scroll);
        }
    }
    /// Reads metadata even if the row is filtered out.
    pub fn row_flags(&self, key: &RowKey) -> Option<TreeRowFlags> {
        Some(self.model.flags(*self.model.indices.get(key)?))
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
        if let Some(sticky) = &mut rows.sticky
            && sticky.key == e.row.key
        {
            sticky.label = e.row.label.clone();
        }
        let Some(token) = rows.pool.slot_token(&e.key) else {
            return Ok(0);
        };
        let key = if rows.string_row_key {
            UiValue::from(e.row.key.as_str())
        } else {
            e.key.to_value()
        };
        rows.pool.refresh_guarded(
            tree,
            store,
            token,
            &[key, UiValue::from(e.row.label.as_str())],
        )?;
        rows.pool.flush_row(tree, store, &e.key)?;
        if let Some(parts) = rows.live.get(&e.key)
            && let Some(mut semantics) = tree.control_semantics(parts.item).cloned()
        {
            semantics.label = Some(e.row.label.clone());
            tree.set_control_semantics(parts.item, Some(semantics));
        }
        Ok(1)
    }
}

impl BaseRuntime {
    /// Commit a sequence against the live model. Invalid keys, offsets and cycles
    /// roll back the batch before any window or focus changes are published.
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
        let view = self.tree_view_mut(id).ok_or(TreeViewError::Unavailable)?;
        let mut c = Changes::default();
        for d in deltas {
            if let Err(error) = view.model.apply(d, &mut c) {
                view.model.rollback(&mut c);
                return Err(error);
            }
        }
        c.touched.extend(&c.relocated);
        let mut stats = TreeDeltaStats {
            touched: c.touched.len(),
            projected: 0,
        };
        if c.relocated.is_empty() && c.visibility.is_empty() && !c.flags {
            for &i in &c.touched {
                match view.publish_label(tree, store, i) {
                    Ok(count) => stats.projected += count,
                    Err(error) => {
                        view.model.rollback(&mut c);
                        for &n in &c.touched {
                            let _ = view.publish_label(tree, store, n);
                        }
                        return Err(error);
                    }
                }
            }
            return Ok(stats);
        }
        let mut reading = view.reading_anchor(tree);
        if let Some((anchor, _)) = &mut reading {
            anchor.at_tail = false;
        }
        if let Some(rename) = &view.rename
            && !view.model.query.is_empty()
            && let Some(&i) = view.model.indices.get(&rename.key)
            && !view.model.entries[i].kept
        {
            view.model.adjust(Some(i), 0, 1, &mut c);
            view.model.draft_pin = Some(i);
        }
        view.model.reconcile(&mut c);
        let scroll = match view.check_model_position(tree, &view.model, &[], reading.as_ref()) {
            Ok(scroll) => scroll,
            Err(error) => {
                view.model.rollback(&mut c);
                view.model.recover_order();
                return Err(error);
            }
        };
        for &i in &c.relocated {
            if !view.model.live(i) {
                let key = &view.model.entries[i].key;
                if !view.model.indices.contains_key(key) {
                    view.row_heights.remove(key);
                    view.model.locked_rows.remove(key);
                }
                if view.model.draft_pin == Some(i) {
                    view.model.draft_pin = None;
                }
                view.model.release(i);
            }
        }
        view.apply_model_position(tree, &[], scroll);
        self.refresh_tree_view(tree, store, id)?;
        stats.projected = self.tree_view(id).unwrap().mounted_rows().count();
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
