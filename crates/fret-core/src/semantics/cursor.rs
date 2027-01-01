use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{NodeId, TreeId, UiTree};

use super::{A11yChange, announcements::Announcements};

const HISTORY_LIMIT: usize = 65_536;
type Change = (NodeId, A11yChange);

/// The unread history expired. Rebuild the projection from the current tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct A11yLagged;

/// An independent, opt-in reader of a tree's accessibility changes.
#[derive(Debug)]
pub struct A11yCursor {
    tree: TreeId,
    position: u64,
    structural_only: bool,
    read_position: Arc<AtomicU64>,
    _subscription: Weak<()>,
}

#[derive(Debug, Default)]
pub(crate) struct A11yChanges {
    subscribers: OnceLock<Arc<()>>,
    structural_subscribers: OnceLock<Arc<()>>,
    cursors: Mutex<Vec<Weak<AtomicU64>>>,
    history: VecDeque<Change>,
    position: u64,
    pub(super) active_descendants: FxHashMap<NodeId, smallvec::SmallVec<[NodeId; 1]>>,
    pub(super) description_anchors: FxHashMap<NodeId, NodeId>,
    pub(super) descriptions: FxHashMap<NodeId, SmallVec<[NodeId; 4]>>,
    pub(super) announcements: Announcements,
}

impl A11yChanges {
    #[cfg(debug_assertions)]
    pub(crate) fn retired(&self, id: NodeId) -> bool {
        !self.active_descendants.contains_key(&id)
            && !self.description_anchors.contains_key(&id)
            && !self.descriptions.contains_key(&id)
            && self.announcements.retired(id)
    }

    pub(crate) fn begin_removals(&mut self) -> bool {
        self.listens_to(A11yChange::Removed)
    }

    pub(crate) fn remove_node(&mut self, node: NodeId, announcements: bool, record: bool) {
        if announcements {
            self.announcements.remove(node);
        }
        if record {
            self.push(node, A11yChange::Removed);
        }
    }

    fn subscribe(&self, tree: TreeId, structural_only: bool) -> A11yCursor {
        let subscribers = if structural_only {
            &self.structural_subscribers
        } else {
            &self.subscribers
        };
        let read_position = Arc::new(AtomicU64::new(self.position));
        {
            let mut cursors = self.cursors.lock().unwrap_or_else(PoisonError::into_inner);
            cursors.retain(|entry| entry.strong_count() > 0);
            cursors.push(Arc::downgrade(&read_position));
        }
        A11yCursor {
            tree,
            position: self.position,
            structural_only,
            read_position,
            _subscription: Arc::downgrade(subscribers.get_or_init(|| Arc::new(()))),
        }
    }

    pub(crate) fn record(&mut self, node: NodeId, change: A11yChange) {
        if self.listens_to(change) {
            self.push(node, change);
        }
    }

    fn listens_to(&mut self, change: A11yChange) -> bool {
        let live = |subscribers: &OnceLock<Arc<()>>| {
            subscribers
                .get()
                .is_some_and(|token| Arc::weak_count(token) != 0)
        };
        if !live(&self.subscribers) {
            if !live(&self.structural_subscribers) {
                if self.history.capacity() != 0 {
                    self.history = VecDeque::new();
                }
                let cursors = self
                    .cursors
                    .get_mut()
                    .unwrap_or_else(PoisonError::into_inner);
                if cursors.capacity() != 0 {
                    *cursors = Vec::new();
                }
                return false;
            }
            return change != A11yChange::Transform;
        }
        true
    }

    fn reclaim_read_prefix(&mut self) {
        let len = self.history.len();
        if len == 0 {
            return;
        }
        let cursors = self
            .cursors
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        let mut max_unread = 0usize;
        cursors.retain(|entry| {
            let Some(cursor) = entry.upgrade() else {
                return false;
            };
            let unread = self.position.wrapping_sub(cursor.load(Ordering::Relaxed));
            if unread <= len as u64 {
                max_unread = max_unread.max(unread as usize);
            }
            true
        });
        let reclaim = len - max_unread;
        if reclaim == len {
            self.history.clear();
        } else if reclaim > 0 {
            self.history.drain(..reclaim);
        }
    }

    fn push(&mut self, node: NodeId, change: A11yChange) {
        if !self.history.is_empty()
            && (self.history.len() == self.history.capacity()
                || self.history.len() == HISTORY_LIMIT)
        {
            self.reclaim_read_prefix();
        }
        if self.history.len() == HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.history.push_back((node, change));
        self.position = self.position.wrapping_add(1);
    }
}

impl A11yCursor {
    /// Tests for unread history without advancing this subscription.
    pub fn has_pending(&self, tree: &UiTree) -> bool {
        self.tree == tree.id() && self.position != tree.a11y_changes.position
    }

    /// Advances the cursor and borrows the unread records in publication order without
    /// allocating. A node can appear more than once. A foreign tree yields no records.
    /// If history expired, returns [`A11yLagged`] and advances to the current snapshot.
    pub fn changes<'a>(
        &mut self,
        tree: &'a UiTree,
    ) -> Result<impl Iterator<Item = (NodeId, A11yChange)> + use<'a>, A11yLagged> {
        let source = &tree.a11y_changes;
        let mut unread = 0;
        if self.tree == tree.id() {
            unread = source.position.wrapping_sub(self.position);
            self.position = source.position;
            self.read_position.store(self.position, Ordering::Relaxed);
        }
        if unread > source.history.len() as u64 {
            return Err(A11yLagged);
        }
        let structural_only = self.structural_only;
        Ok(source
            .history
            .iter()
            .skip(source.history.len() - unread as usize)
            .copied()
            .filter(move |&(_, change)| !structural_only || change != A11yChange::Transform))
    }

    /// Reads all unseen changes and advances this subscription.
    ///
    /// Each node is returned once in unspecified order. Removal takes precedence over a full
    /// update, which takes precedence over geometry. A foreign tree yields no changes. If history
    /// expired, returns [`A11yLagged`] and advances to the current snapshot.
    pub fn pull(
        &mut self,
        tree: &UiTree,
    ) -> Result<impl Iterator<Item = (NodeId, A11yChange)> + use<>, A11yLagged> {
        let mut changes = FxHashMap::default();
        for (node, change) in self.changes(tree)? {
            changes
                .entry(node)
                .and_modify(|current| *current = merge(*current, change))
                .or_insert(change);
        }
        Ok(changes.into_iter())
    }
}

fn merge(previous: A11yChange, next: A11yChange) -> A11yChange {
    use A11yChange::{Full, Removed, Transform};
    match (previous, next) {
        (Removed, _) | (_, Removed) => Removed,
        (Full, _) | (_, Full) => Full,
        (Transform, Transform) => Transform,
    }
}

impl UiTree {
    /// Subscribes to changes after the current snapshot. Dropping the cursor unsubscribes it.
    pub fn subscribe_a11y(&self) -> A11yCursor {
        self.a11y_changes.subscribe(self.id(), false)
    }

    /// Subscribes to semantic and removal changes, including occupant retirement.
    /// Geometry-only changes are recorded only while a full subscription is live.
    pub fn subscribe_a11y_structure(&self) -> A11yCursor {
        self.a11y_changes.subscribe(self.id(), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DirtyFlags, NodeKind, NodeStyle};

    #[test]
    fn steady_state_consumption_reclaims_read_prefix_without_growing_history() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut cursor = tree.subscribe_a11y();
        tree.mark_dirty(node, DirtyFlags::A11Y);
        assert_eq!(cursor.changes(&tree).unwrap().count(), 1);
        let initial_cap = tree.a11y_changes.history.capacity();
        assert!(initial_cap > 0 && initial_cap <= 64);
        for _ in 0..10_000 {
            tree.mark_dirty(node, DirtyFlags::A11Y);
            assert_eq!(cursor.changes(&tree).unwrap().count(), 1);
        }
        assert_eq!(tree.a11y_changes.history.capacity(), initial_cap);
        assert!(tree.a11y_changes.history.len() <= initial_cap);
    }

    #[test]
    fn lagged_slow_cursor_does_not_pin_history_for_active_cursor() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut fast = tree.subscribe_a11y();
        let mut slow = tree.subscribe_a11y();
        for _ in 0..HISTORY_LIMIT {
            tree.mark_dirty(node, DirtyFlags::A11Y);
        }
        assert_eq!(fast.changes(&tree).unwrap().count(), HISTORY_LIMIT);
        // Push one past the cap so `slow` lags while `fast` stays current.
        tree.mark_dirty(node, DirtyFlags::A11Y);
        assert_eq!(fast.changes(&tree).unwrap().count(), 1);
        // Next push sees `slow` already lagged and reclaims the read prefix.
        tree.mark_dirty(node, DirtyFlags::A11Y);
        assert_eq!(tree.a11y_changes.history.len(), 1);
        assert_eq!(fast.changes(&tree).unwrap().count(), 1);
        assert!(matches!(slow.changes(&tree), Err(A11yLagged)));
    }

    #[test]
    fn dropping_all_cursors_releases_history_and_cursor_slots() {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        for _ in 0..64 {
            let _temp = tree.subscribe_a11y();
        }
        assert_eq!(
            tree.a11y_changes
                .cursors
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            1
        );
        {
            let mut cursor = tree.subscribe_a11y();
            tree.mark_dirty(node, DirtyFlags::A11Y);
            assert_eq!(cursor.changes(&tree).unwrap().count(), 1);
        }
        tree.mark_dirty(node, DirtyFlags::A11Y);
        assert_eq!(tree.a11y_changes.history.capacity(), 0);
        assert_eq!(
            tree.a11y_changes
                .cursors
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .capacity(),
            0
        );
    }
}
