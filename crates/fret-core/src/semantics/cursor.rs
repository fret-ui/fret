use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock, Weak},
};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{NodeId, TreeId, UiTree};

use super::{A11yChange, announcements::Announcements};

const HISTORY_LIMIT: usize = 4096;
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
    _subscription: Weak<()>,
}

#[derive(Debug, Default)]
pub(crate) struct A11yChanges {
    subscribers: OnceLock<Arc<()>>,
    structural_subscribers: OnceLock<Arc<()>>,
    history: VecDeque<Change>,
    position: u64,
    pub(super) active_descendants: FxHashMap<NodeId, smallvec::SmallVec<[NodeId; 1]>>,
    pub(super) description_anchors: FxHashMap<NodeId, NodeId>,
    pub(super) descriptions: FxHashMap<NodeId, SmallVec<[NodeId; 4]>>,
    pub(super) announcements: Announcements,
}

impl A11yChanges {
    pub(crate) fn remove_node(&mut self, node: NodeId) {
        self.announcements.remove(node);
        self.record(node, A11yChange::Removed);
    }

    fn subscribe(&self, tree: TreeId, structural_only: bool) -> A11yCursor {
        let subscribers = if structural_only {
            &self.structural_subscribers
        } else {
            &self.subscribers
        };
        A11yCursor {
            tree,
            position: self.position,
            structural_only,
            _subscription: Arc::downgrade(subscribers.get_or_init(|| Arc::new(()))),
        }
    }

    pub(crate) fn record(&mut self, node: NodeId, change: A11yChange) {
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
                return;
            }
            if change == A11yChange::Transform {
                return;
            }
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
