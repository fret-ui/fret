use super::{Document, DocumentEdit, GROUP_SIZE, GROUPS, Result, SceneObject, Targets};
use std::collections::{HashMap, HashSet};

// A batch can visit many branches sharing the same path to the root. Cache
// whether each path includes a detached, moved, or otherwise unavailable node.
#[derive(Default)]
struct BatchAncestors {
    blocked: HashMap<usize, bool>,
    path: Vec<usize>,
}

impl BatchAncestors {
    fn blocked(
        &mut self,
        targets: &Targets,
        selected: &HashSet<usize>,
        mut next: Option<usize>,
    ) -> bool {
        let blocked = loop {
            let Some(id) = next else { break false };
            #[cfg(test)]
            tests::ANCESTOR_STEPS.set(tests::ANCESTOR_STEPS.get() + 1);
            if let Some(&blocked) = self.blocked.get(&id) {
                break blocked;
            }
            self.path.push(id);
            let Some(object) = targets.live(id) else {
                break true;
            };
            if selected.contains(&id) {
                break true;
            }
            next = object.parent;
        };
        self.blocked
            .extend(self.path.drain(..).map(|id| (id, blocked)));
        blocked
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Destination {
    Before,
    After,
    Inside,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Placement {
    parent: Option<usize>,
    index: usize,
}

// A detached root retains its subtree and reflected values in its stable object slot.
// Only the root link and the liveness of its descendants change on delete or restore.
pub(in super::super) struct Link {
    id: usize,
    before: Option<Placement>,
    after: Option<Placement>,
}

pub(in super::super) enum Structure {
    Links(Vec<Link>),
    Rename {
        id: usize,
        before: String,
        after: String,
    },
    Layer {
        id: usize,
        before: u8,
        after: u8,
    },
    Lock {
        id: usize,
        locked: bool,
    },
}

// Capture each change at commit time, including intermediate states when the
// scene is hidden across several edits or history replays.
pub(in super::super) enum RowChange {
    Label(usize, String),
    Flags(usize, bool),
    Insert {
        id: usize,
        parent: Option<usize>,
        index: usize,
        name: String,
        branch: bool,
    },
    Remove(Vec<usize>),
    Move(usize, Option<usize>, usize),
}

impl Targets {
    pub(super) fn record_property(&self, edit: &super::PropertyEdit, out: &mut Vec<RowChange>) {
        if edit.path() == super::VISIBLE {
            for change in edit.changes() {
                let id = change.target().target.0 as usize;
                out.push(RowChange::Flags(id, self.objects[id].locked));
            }
        }
    }

    pub(super) fn record_structure(&self, edit: &Structure, redo: bool, out: &mut Vec<RowChange>) {
        let links = match edit {
            Structure::Rename { id, .. } => {
                return out.push(RowChange::Label(*id, self.objects[*id].name.clone()));
            }
            Structure::Layer { id, .. } | Structure::Lock { id, .. } => {
                return out.push(RowChange::Flags(*id, self.objects[*id].locked));
            }
            Structure::Links(links) => links,
        };
        let mut moves = Vec::new();
        let mut inserts = Vec::new();
        for link in links {
            let (from, to) = if redo {
                (link.before, link.after)
            } else {
                (link.after, link.before)
            };
            match (from, to) {
                (_, None) => {
                    let mut removed = vec![link.id];
                    let mut cursor = 0;
                    while cursor < removed.len() {
                        removed.extend_from_slice(&self.objects[removed[cursor]].children);
                        cursor += 1;
                    }
                    out.push(RowChange::Remove(removed));
                }
                (Some(_), Some(p)) => moves.push((link.id, p)),
                (None, Some(p)) => inserts.push((link.id, p.index)),
            }
        }
        // Stage multi-move roots in a prefix so all final sibling indices are
        // valid even when undo scatters the sources across different parents.
        if moves.len() > 1 {
            for &(id, _) in &moves {
                out.push(RowChange::Move(id, None, 0));
            }
            moves.sort_by_key(|(_, p)| p.index);
        }
        let mut remaining = moves.len();
        for (id, p) in moves {
            remaining -= 1;
            let offset = if p.parent.is_none() { remaining } else { 0 };
            out.push(RowChange::Move(id, p.parent, p.index + offset));
        }
        // Create inserts one root. Delete records each parent's roots in sibling
        // order, so undo only needs to reverse the stack for depth-first replay.
        inserts.reverse();
        while let Some((id, index)) = inserts.pop() {
            let object = &self.objects[id];
            out.push(RowChange::Insert {
                id,
                parent: object.parent,
                index,
                name: object.name.clone(),
                branch: !object.children.is_empty(),
            });
            if object.locked {
                out.push(RowChange::Flags(id, true));
            }
            inserts.extend(
                object
                    .children
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(index, &id)| (id, index)),
            );
        }
    }

    pub(super) fn scene(document: fret_inspector::DocumentId) -> Self {
        const PARENTS: [Option<usize>; GROUP_SIZE] = [
            None,
            Some(0),
            Some(1),
            Some(2),
            Some(2),
            Some(1),
            Some(5),
            Some(5),
            Some(0),
            Some(8),
        ];
        let mut scene = Self {
            document,
            roots: Vec::with_capacity(GROUPS),
            objects: (0..GROUPS * GROUP_SIZE).map(SceneObject::new).collect(),
            preview: Default::default(),
        };
        for id in 0..scene.objects.len() {
            let slot = id % GROUP_SIZE;
            let parent = PARENTS[slot].map(|p| id - slot + p);
            scene.objects[id].parent = parent;
            scene.children_mut(parent).push(id);
        }
        scene
    }

    fn live(&self, id: usize) -> Option<&SceneObject> {
        self.objects.get(id).filter(|o| o.alive)
    }

    fn children(&self, parent: Option<usize>) -> &[usize] {
        parent.map_or(&self.roots, |id| &self.objects[id].children)
    }

    fn children_mut(&mut self, parent: Option<usize>) -> &mut Vec<usize> {
        match parent {
            Some(id) => &mut self.objects[id].children,
            None => &mut self.roots,
        }
    }

    fn placement(&self, id: usize) -> Option<Placement> {
        let parent = self.live(id)?.parent;
        let index = self.children(parent).iter().position(|&s| s == id)?;
        Some(Placement { parent, index })
    }

    fn ancestors(&self, id: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.objects[id].parent, |&p| self.objects[p].parent)
    }

    fn top_level(&self, ids: &[usize]) -> Vec<usize> {
        let mut sources = HashSet::with_capacity(ids.len());
        let mut roots: Vec<_> = ids
            .iter()
            .copied()
            .filter(|&id| sources.insert(id))
            .collect();
        let mut ancestors = BatchAncestors::default();
        roots.retain(|&id| !ancestors.blocked(self, &sources, self.objects[id].parent));
        roots
    }

    fn plan_move(&self, ids: &[usize], target: usize, zone: Destination) -> Option<Vec<Link>> {
        let mut to = match zone {
            Destination::Inside => Placement {
                parent: Some(target),
                index: self.objects[target].children.len(),
            },
            Destination::Before | Destination::After => self.placement(target)?,
        };
        to.index += usize::from(zone == Destination::After);
        let mut roots = Vec::new();
        for id in self.top_level(ids) {
            let from = self.placement(id)?;
            let mut order = vec![from.index];
            for parent in self.ancestors(id) {
                order.push(self.placement(parent)?.index);
            }
            order.reverse();
            roots.push((order, id, from));
        }
        roots.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        to.index -= roots
            .iter()
            .filter(|(_, _, p)| p.parent == to.parent && p.index < to.index)
            .count();
        let links: Vec<_> = roots
            .into_iter()
            .enumerate()
            .map(|(offset, (_, id, from))| Link {
                id,
                before: Some(from),
                after: Some(Placement {
                    index: to.index + offset,
                    ..to
                }),
            })
            .collect();
        links.iter().any(|l| l.before != l.after).then_some(links)
    }

    pub(super) fn apply_structure(&mut self, edit: &Structure, redo: bool) -> Result<()> {
        match edit {
            Structure::Rename { id, before, after } => {
                let (from, to) = if redo {
                    (before, after)
                } else {
                    (after, before)
                };
                let object = self
                    .objects
                    .get_mut(*id)
                    .filter(|o| o.alive && o.name == *from)
                    .ok_or("Stale rename")?;
                object.name.clone_from(to);
            }
            Structure::Layer { id, before, after } => {
                let (from, to) = if redo {
                    (before, after)
                } else {
                    (after, before)
                };
                let object = self
                    .objects
                    .get_mut(*id)
                    .filter(|o| o.alive && o.layer == *from)
                    .ok_or("Stale layer")?;
                object.layer = *to;
            }
            Structure::Lock { id, locked } => {
                let object = self
                    .objects
                    .get_mut(*id)
                    .filter(|o| o.alive && o.locked == (*locked != redo))
                    .ok_or("Stale lock")?;
                object.locked = !object.locked;
            }
            Structure::Links(links) => self.apply_links(links, redo)?,
        }
        Ok(())
    }

    fn apply_links(&mut self, links: &[Link], redo: bool) -> Result<()> {
        // Validate and stage only affected sibling lists before changing any object.
        let keys: HashSet<_> = links.iter().map(|l| l.id).collect();
        if keys.len() != links.len() {
            return Err("Duplicate scene link".into());
        }
        let mut incoming = HashMap::<_, Vec<(usize, usize)>>::new();
        let mut placements = Vec::with_capacity(links.len());
        let mut ancestors = BatchAncestors::default();
        for link in links {
            let (from, to) = if redo {
                (link.before, link.after)
            } else {
                (link.after, link.before)
            };
            if self
                .objects
                .get(link.id)
                .is_none_or(|o| o.alive != from.is_some())
                || from.is_some_and(|p| {
                    self.objects[link.id].parent != p.parent
                        || self.children(p.parent).get(p.index) != Some(&link.id)
                })
                || ancestors.blocked(self, &keys, to.and_then(|p| p.parent))
            {
                return Err("Stale scene placement".into());
            }
            if let Some(p) = from {
                incoming.entry(p.parent).or_default();
            }
            if let Some(p) = to {
                incoming
                    .entry(p.parent)
                    .or_default()
                    .push((p.index, link.id));
            }
            placements.push((link.id, to));
        }
        let mut staged = Vec::with_capacity(incoming.len());
        for (parent, mut additions) in incoming {
            if !additions.is_sorted_by_key(|&(index, _)| index) {
                additions.sort_unstable_by_key(|&(index, _)| index);
            }
            let siblings = self.children(parent);
            #[cfg(test)]
            tests::SIBLING_STEPS.set(tests::SIBLING_STEPS.get() + siblings.len() + additions.len());
            let mut retained = siblings.iter().copied().filter(|id| !keys.contains(id));
            let mut merged = Vec::with_capacity(siblings.len() + additions.len());
            for (index, id) in additions {
                let count = index
                    .checked_sub(merged.len())
                    .ok_or("Duplicate insertion index")?;
                merged.extend(retained.by_ref().take(count));
                if merged.len() != index {
                    return Err("Stale insertion index".into());
                }
                merged.push(id);
            }
            merged.extend(retained);
            staged.push((parent, merged));
        }
        for (parent, children) in staged {
            *self.children_mut(parent) = children;
        }
        let mut pending = Vec::new();
        for (id, to) in placements {
            self.objects[id].parent = to.and_then(|p| p.parent);
            if self.objects[id].alive != to.is_some() {
                pending.push(id);
                while let Some(i) = pending.pop() {
                    self.objects[i].alive = to.is_some();
                    pending.extend_from_slice(&self.objects[i].children);
                }
            }
        }
        Ok(())
    }
}

impl Document {
    fn structure(&mut self, label: &str, edit: Structure) -> Result<bool> {
        self.targets.apply_structure(&edit, true)?;
        self.targets
            .record_structure(&edit, true, &mut self.changes);
        self.record(label, DocumentEdit::Structure(edit));
        Ok(true)
    }

    pub fn create(&mut self, parent: Option<usize>, index: usize, name: &str) -> Result<usize> {
        if name.trim().is_empty()
            || parent.is_some_and(|p| self.targets.live(p).is_none_or(|o| o.locked))
            || index > self.targets.children(parent).len()
        {
            return Err("Invalid scene insertion".into());
        }
        let id = self.targets.objects.len();
        let mut object = SceneObject::new(id);
        object.name = name.to_owned();
        object.alive = false;
        self.targets.objects.push(object);
        self.structure(
            "Create object",
            Structure::Links(vec![Link {
                id,
                before: None,
                after: Some(Placement { parent, index }),
            }]),
        )?;
        Ok(id)
    }

    fn editable(&self, id: usize) -> bool {
        self.targets.live(id).is_some_and(|object| !object.locked)
    }

    pub fn can_rename(&self, id: usize) -> bool {
        self.editable(id)
    }

    pub fn can_change_layer(&self, id: usize) -> bool {
        self.editable(id)
    }

    pub fn can_delete(&self, ids: &[usize]) -> bool {
        !ids.is_empty() && ids.iter().all(|&id| self.editable(id))
    }

    pub fn can_reparent(&self, ids: &[usize], target: usize, zone: Destination) -> bool {
        self.can_delete(ids)
            && self.editable(target)
            && !ids.contains(&target)
            && !self.targets.ancestors(target).any(|p| ids.contains(&p))
            && (zone == Destination::Inside
                || self.targets.objects[target]
                    .parent
                    .is_none_or(|p| self.editable(p)))
    }

    pub fn rename(&mut self, id: usize, name: &str) -> Result<bool> {
        if !self.can_rename(id) || name.trim().is_empty() || self.targets.objects[id].name == name {
            return Ok(false);
        }
        let o = &self.targets.objects[id];
        self.structure(
            "Rename",
            Structure::Rename {
                id,
                before: o.name.clone(),
                after: name.to_owned(),
            },
        )
    }

    pub fn next_layer(&mut self, id: usize) -> Result<Option<u8>> {
        if !self.can_change_layer(id) {
            return Ok(None);
        }
        let o = &self.targets.objects[id];
        let after = o.layer % 4 + 1;
        self.structure(
            "Change layer",
            Structure::Layer {
                id,
                before: o.layer,
                after,
            },
        )?;
        Ok(Some(after))
    }

    pub fn toggle_lock(&mut self, id: usize) -> Result<bool> {
        let Some(o) = self.targets.live(id) else {
            return Ok(false);
        };
        self.structure(
            "Toggle lock",
            Structure::Lock {
                id,
                locked: !o.locked,
            },
        )
    }

    pub fn delete(&mut self, ids: &[usize]) -> Result<bool> {
        if !self.can_delete(ids) {
            return Ok(false);
        }
        let roots = self.targets.top_level(ids);
        let mut seen = HashSet::new();
        let parents: Vec<_> = roots
            .iter()
            .map(|&id| self.targets.objects[id].parent)
            .filter(|&parent| seen.insert(parent))
            .collect();
        let roots: HashSet<_> = roots.into_iter().collect();
        let mut links = Vec::with_capacity(roots.len());
        for parent in parents {
            for (index, &id) in self.targets.children(parent).iter().enumerate() {
                #[cfg(test)]
                tests::SIBLING_STEPS.set(tests::SIBLING_STEPS.get() + 1);
                if roots.contains(&id) {
                    links.push(Link {
                        id,
                        before: Some(Placement { parent, index }),
                        after: None,
                    });
                }
            }
        }
        if links.len() != roots.len() {
            return Err("Stale delete placement".into());
        }
        self.structure("Delete subtree", Structure::Links(links))
    }

    pub fn reparent(&mut self, ids: &[usize], target: usize, zone: Destination) -> Result<bool> {
        if !self.can_reparent(ids, target, zone) {
            return Ok(false);
        }
        let Some(links) = self.targets.plan_move(ids, target, zone) else {
            return Ok(false);
        };
        self.structure("Reparent objects", Structure::Links(links))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        HistoryDirection::{Redo, Undo},
        PREVIEW_OBJECT,
    };
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub(super) static ANCESTOR_STEPS: Cell<usize> = const { Cell::new(0) };
        pub(super) static SIBLING_STEPS: Cell<usize> = const { Cell::new(0) };
    }

    fn assert_linear_delete_undo(
        doc: &mut Document,
        ids: &[usize],
        expected: &[usize],
    ) -> Result<()> {
        let objects = doc.targets.objects.clone();
        let roots = doc.targets.roots.clone();
        ANCESTOR_STEPS.set(0);
        SIBLING_STEPS.set(0);
        assert!(doc.delete(ids)?);
        assert!(ids.iter().all(|&id| doc.targets.live(id).is_none()));
        doc.changes.clear();
        assert!(doc.replay(Undo)?);
        assert_eq!(doc.targets.roots, roots);
        assert_eq!(doc.targets.objects, objects);
        let inserts: Vec<_> = doc
            .changes
            .iter()
            .filter_map(|change| match change {
                RowChange::Insert { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(inserts, expected);
        // Each pass visits a distinct ancestor once plus one cache hit per source.
        assert!(ANCESTOR_STEPS.get() <= 2 * (objects.len() + ids.len()));
        // One scan to plan, then one merge per affected list in each direction.
        assert!(SIBLING_STEPS.get() <= 3 * objects.len());
        Ok(())
    }

    #[test]
    fn batch_delete_undo_keeps_encounter_order_across_three_thousand_parents() -> Result<()> {
        let mut doc = Document::default();
        let mut ids = Vec::new();
        let mut expected = Vec::new();
        for group in (0..GROUPS).rev() {
            let base = group * GROUP_SIZE;
            ids.extend([9, 4, 6, 3, 4].map(|i| base + i));
            expected.extend([9, 3, 4, 6].map(|i| base + i));
        }
        assert_linear_delete_undo(&mut doc, &ids, &expected)
    }

    #[test]
    fn batch_delete_undo_shares_a_deep_ancestor_chain_across_siblings() -> Result<()> {
        let mut doc = Document::default();
        let targets = &mut doc.targets;
        let depth = 4096;
        targets.roots = vec![0];
        for object in &mut targets.objects {
            object.children.clear();
        }
        for id in 1..targets.objects.len() {
            let parent = id.min(depth) - 1;
            targets.objects[id].parent = Some(parent);
            targets.objects[parent].children.push(id);
        }
        let expected: Vec<_> = (depth..targets.objects.len()).step_by(2).collect();
        let ids: Vec<_> = expected.iter().rev().copied().collect();
        assert_linear_delete_undo(&mut doc, &ids, &expected)
    }

    #[test]
    fn batch_delete_merges_ten_thousand_siblings_in_exact_order() -> Result<()> {
        let mut doc = Document::default();
        let parent = doc.create(None, 0, "root")?;
        let start = doc.targets.objects.len();
        let all: Vec<_> = (start..start + 10_000).collect();
        for &id in &all {
            let mut object = SceneObject::new(id);
            object.parent = Some(parent);
            doc.targets.objects.push(object);
        }
        doc.targets.objects[parent].children.clone_from(&all);
        let removed: Vec<_> = all.iter().rev().step_by(4).copied().collect();
        assert!(doc.delete(&removed)?);
        assert_eq!(doc.targets.objects[parent].children.len(), 7500);
        assert!(doc.replay(Undo)?);
        assert_eq!(doc.targets.objects[parent].children, all);
        assert!(
            all.iter()
                .all(|&id| doc.targets.live(id).unwrap().parent == Some(parent))
        );
        Ok(())
    }

    #[test]
    fn outliner_reparents_top_level_sources_in_tree_order_and_replays_as_one_edit() -> Result<()> {
        let mut doc = Document::default();
        let root = doc.create(None, 0, "root")?;
        let a = doc.create(Some(root), 0, "a")?;
        let child = doc.create(Some(a), 0, "a-child")?;
        let b = doc.create(Some(root), 1, "b")?;
        let destination = doc.create(None, 1, "destination")?;
        let existing = doc.create(Some(destination), 0, "existing")?;
        let sources = [b, child, a];
        for zone in [Destination::Before, Destination::Inside, Destination::After] {
            assert!(!doc.reparent(&[a, b], child, zone)?);
        }
        doc.toggle_lock(b)?;
        assert!(!doc.reparent(&sources, destination, Destination::Inside)?);
        doc.toggle_lock(b)?;
        let links = doc
            .targets
            .plan_move(&sources, destination, Destination::Inside)
            .ok_or("Batch move rejected")?;
        assert!(doc.reparent(&sources, destination, Destination::Inside)?);
        assert_eq!(doc.targets.objects[destination].children, [existing, a, b]);
        assert_eq!(doc.targets.objects[child].parent, Some(a));
        assert!(!doc.reparent(&sources, existing, Destination::After)?);
        assert!(doc.replay(Undo)?);
        assert_eq!(doc.targets.objects[root].children, [a, b]);
        assert!(doc.delete(&[b])?);
        assert!(doc.targets.apply_links(&links, true).is_err());
        assert_eq!(doc.targets.objects[a].parent, Some(root));
        Ok(())
    }

    #[test]
    fn d02_headless_scene_round_trips_all_live_objects_and_order() -> Result<()> {
        let mut doc = Document::default();
        let snapshot = |doc: &Document| {
            (
                doc.targets.roots.clone(),
                doc.targets
                    .objects
                    .iter()
                    .filter(|o| o.alive)
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let initial = snapshot(&doc);
        let id = doc.create(Some(0), 1, "New")?;
        assert_ne!(id as u64, PREVIEW_OBJECT.0);
        assert_eq!(doc.targets.objects[0].children, [1, id, 8]);
        assert!(doc.rename(id, "Camera")?);
        assert!(doc.toggle_visibility(id)?);
        assert_eq!(doc.next_layer(id)?, Some(2));
        assert!(doc.reparent(&[id], 5, Destination::Before)?);
        assert_eq!(doc.targets.objects[1].children, [2, id, 5]);
        assert!(doc.toggle_lock(id)?);
        let moved = snapshot(&doc);
        assert!(doc.delete(&[2, 3, 5, 8, 10])?);
        assert_eq!(doc.targets.objects[1].children, [id]);
        assert_eq!(doc.targets.objects[id].name, "Camera");
        assert!(!doc.targets.objects[id].visible && doc.targets.objects[id].locked);
        assert!((10..20).all(|i| !doc.targets.objects[i].alive));
        let final_state = snapshot(&doc);
        let count = doc.history.undo_len();
        for i in 0..count {
            assert!(doc.replay(Undo)?);
            if i == 0 {
                assert_eq!(snapshot(&doc), moved);
            }
            assert_eq!(doc.revision, (count + i + 1) as u64);
        }
        assert_eq!(snapshot(&doc), initial);
        for _ in 0..count {
            assert!(doc.replay(Redo)?);
        }
        assert_eq!(snapshot(&doc), final_state);
        assert_eq!(doc.revision, 3 * count as u64);
        Ok(())
    }

    #[test]
    fn d04_same_revision_retry_rejects_late_and_duplicate_callbacks() -> Result<()> {
        let mut doc = Document::default();
        doc.toggle_visibility(0)?;
        let failed = doc.begin_save().unwrap();
        assert!(doc.begin_save().is_none());
        assert!(doc.history.fail_save(failed));
        let retry = doc.begin_save().unwrap();
        assert_eq!(retry.revision(), failed.revision());
        assert!(retry.request_id() > failed.request_id());
        assert!(!doc.history.complete_save(failed));
        assert!(doc.history.is_dirty());
        assert!(doc.history.has_in_flight_save());
        assert!(doc.history.complete_save(retry));
        assert!(!doc.history.is_dirty());
        let third = doc.begin_save().unwrap();
        assert!(!doc.history.fail_save(retry));
        assert!(doc.history.has_in_flight_save());
        assert!(doc.history.complete_save(third));
        Ok(())
    }

    #[test]
    fn d04_async_save_records_the_captured_state_only_on_success() -> Result<()> {
        let mut doc = Document::default();
        for _ in 0..8 {
            doc.toggle_visibility(0)?;
        }
        let saved = doc.begin_save().unwrap();
        assert_eq!(saved.revision(), 8);
        doc.toggle_visibility(1)?;
        assert_eq!(doc.revision, 9);
        assert!(doc.history.complete_save(saved));
        assert!(doc.history.is_dirty());
        let failed = doc.begin_save().unwrap();
        assert!(doc.history.fail_save(failed));
        assert_eq!(doc.history.save_revision(), 8);
        assert!(doc.history.is_dirty());
        assert!(doc.replay(Undo)?);
        assert!(!doc.history.is_dirty());
        assert!(doc.replay(Redo)?);
        assert!(doc.history.is_dirty());
        Ok(())
    }
}
