//! Host-published vectors. Names are dynamic, unlike the fixed bundle texture paths.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use fret_core::{NodeId, OccupantId, RemovalCursor, TreeId, UiTree};
use fret_render::Icon;
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;

use super::super::{MountedBundle, paint::IconOverrides};
use crate::{
    DataStore,
    store::{FlushStats, MountToken},
};

/// Reason a logical icon could not be registered. Failed writes keep the previous icon.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IconRegistrationError {
    /// The name is empty, padded with whitespace, contains NUL or includes the URI prefix.
    #[error("expected a nonempty, trimmed icon name without NUL or the icon:// prefix")]
    InvalidName,
    /// The renderer could not decode a drawable monochrome SVG.
    #[error("invalid or unsupported SVG icon")]
    InvalidSvg,
}

pub(in crate::runtime::mount) fn validate(name: &str) -> Result<(), IconRegistrationError> {
    if name.is_empty() || name.trim() != name || name.contains('\0') || name.starts_with("icon://")
    {
        return Err(IconRegistrationError::InvalidName);
    }
    Ok(())
}

// Separately decoded SVGs have distinct mask IDs even when the paths are identical.
pub(in crate::runtime::mount) fn same_icon(a: &Icon, b: &Icon) -> bool {
    a == b
        || (a.view_box() == b.view_box()
            && a.is_mirrored_horizontal() == b.is_mirrored_horizontal()
            && a.paths() == b.paths())
}

impl DataStore {
    /// Publishes a logical vector for `icon://name` bindings. Returns whether its geometry changed.
    pub fn publish_icon(
        &mut self,
        name: impl AsRef<str>,
        icon: Icon,
    ) -> Result<bool, IconRegistrationError> {
        let name = name.as_ref();
        validate(name)?;
        if let Some(current) = self.icon_registry.values.get_mut(name) {
            if same_icon(current, &icon) {
                return Ok(false);
            }
            *current = icon;
        } else {
            self.icon_registry.values.insert(name.into(), icon);
        }
        self.icon_changed(name);
        Ok(true)
    }

    /// Decodes a monochrome SVG and publishes it under a logical name without the URI prefix.
    pub fn publish_icon_svg(
        &mut self,
        name: impl AsRef<str>,
        svg_bytes: &[u8],
    ) -> Result<bool, IconRegistrationError> {
        let name = name.as_ref();
        validate(name)?;
        self.publish_icon(
            name,
            Icon::from_svg_bytes(svg_bytes).ok_or(IconRegistrationError::InvalidSvg)?,
        )
    }

    /// Removes a published vector, revealing each mount's fallback on the next flush.
    pub fn remove_icon(&mut self, name: &str) -> bool {
        if self.icon_registry.values.remove(name).is_none() {
            return false;
        }
        self.icon_changed(name);
        true
    }

    /// Looks up a host publication by logical name, excluding mount-local fallbacks.
    pub fn icon(&self, name: &str) -> Option<&Icon> {
        self.icon_registry.values.get(name)
    }

    pub(crate) fn flush_compiled_icons(&self, tree: &mut UiTree, stats: &mut FlushStats) {
        let Some(readers) = &self.icon_registry.readers else {
            return;
        };
        for work in self
            .icon_registry
            .trees
            .get(&tree.id())
            .into_iter()
            .flatten()
            .filter_map(Weak::upgrade)
        {
            let mut readers = lock(readers);
            let mut work = lock(&work);
            work.prune(tree, &mut readers);
            drop(readers);
            work.flush(tree, self, stats);
        }
    }
}

type Inbox = Mutex<IconWork>;
type Bucket = FxHashMap<(u64, NodeId), Weak<Inbox>>;

#[derive(Default)]
struct Readers {
    active: FxHashMap<SmolStr, Bucket>,
    // Recycle a single small bucket without retaining historical names or large fan-outs.
    spare: Bucket,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
pub(crate) struct IconRegistry {
    values: FxHashMap<SmolStr, Icon>,
    readers: Option<Arc<Mutex<Readers>>>,
    trees: FxHashMap<TreeId, Vec<Weak<Inbox>>>,
}

impl IconRegistry {
    pub(crate) fn changed(&self, name: &str) {
        let Some(readers) = &self.readers else { return };
        let readers = lock(readers);
        if let Some(nodes) = readers.active.get(name) {
            for (&(_, node), inbox) in nodes {
                if let Some(work) = inbox.upgrade() {
                    lock(&work).pending.insert(node);
                }
            }
        }
    }

    pub(crate) fn remove_tree(&mut self, tree: TreeId) {
        if let Some(mounts) = self.trees.remove(&tree)
            && let Some(readers) = &self.readers
        {
            let mut readers = lock(readers);
            for work in mounts.iter().filter_map(Weak::upgrade) {
                lock(&work).detach(&mut readers);
            }
        }
    }
}

#[derive(Clone)]
pub(in crate::runtime::mount) struct IconSample {
    pub(in crate::runtime::mount) name: SmolStr,
    pub(in crate::runtime::mount) overrides: IconOverrides,
}

struct Binding {
    index: usize,
    occupant: OccupantId,
    sample: IconSample,
    fallback: Option<Icon>,
}

#[derive(Default)]
struct IconWork {
    id: u64,
    removals: Option<RemovalCursor>,
    owner: Option<MountToken>,
    bindings: FxHashMap<NodeId, Binding>,
    pending: FxHashSet<NodeId>,
}

fn unsubscribe(readers: &mut Readers, id: u64, node: NodeId, name: &str) {
    if let Some(nodes) = readers.active.get_mut(name) {
        nodes.remove(&(id, node));
        if nodes.is_empty()
            && let Some(empty) = readers.active.remove(name)
            && empty.capacity() <= 16
        {
            readers.spare = empty;
        }
    }
}

impl IconWork {
    fn detach(&mut self, readers: &mut Readers) {
        for (node, binding) in self.bindings.drain() {
            unsubscribe(readers, self.id, node, &binding.sample.name);
        }
        self.pending.clear();
        self.removals = None;
    }

    fn prune(&mut self, tree: &UiTree, readers: &mut Readers) {
        let Some(cursor) = &mut self.removals else {
            return;
        };
        match tree.drain_removals(cursor) {
            Ok(removed) => {
                for node in removed {
                    if let Some(binding) = self.bindings.remove(&node) {
                        unsubscribe(readers, self.id, node, &binding.sample.name);
                        self.pending.remove(&node);
                    }
                }
            }
            Err(_) => self.bindings.retain(|&node, binding| {
                let live = binding.occupant.is_live_in(tree);
                if !live {
                    unsubscribe(readers, self.id, node, &binding.sample.name);
                    self.pending.remove(&node);
                }
                live
            }),
        }
    }

    fn flush(&mut self, tree: &mut UiTree, store: &DataStore, stats: &mut FlushStats) {
        if self.pending.is_empty() {
            return;
        }
        let suspended = self
            .owner
            .and_then(|owner| store.mount_changes(owner))
            .filter(|changes| changes.has_subtree_bindings());
        self.pending.retain(|&node| {
            let Some(binding) = self
                .bindings
                .get(&node)
                .filter(|b| b.occupant.is_live_in(tree))
            else {
                return false;
            };
            if !tree.is_painted(node)
                || tree.is_exiting_snapshot(node)
                || crate::store::in_closing_layer(tree, node, store.closing_layers())
                || suspended.is_some_and(|changes| {
                    std::iter::successors(Some(node), |&id| tree.parent(id))
                        .any(|id| changes.suspends_bindings(id))
                })
            {
                return true;
            }
            let icon = store
                .icon(&binding.sample.name)
                .or(binding.fallback.as_ref());
            stats.bindings_evaluated += 1;
            stats.bindings_patched += usize::from(
                binding
                    .sample
                    .overrides
                    .publish(tree, node, icon)
                    .unwrap_or(false),
            );
            false
        });
    }
}

// Both flush paths consume the same work. Reprojecting a path cancels any queued
// update for its previous name, including a publication earlier in this frame.
pub(in crate::runtime::mount) struct IconInputs {
    readers: Arc<Mutex<Readers>>,
    work: Arc<Inbox>,
}

impl IconInputs {
    pub(in crate::runtime::mount) fn renew(&self, node: NodeId, occupant: fret_core::OccupantId) {
        if let Some(binding) = lock(&self.work).bindings.get_mut(&node) {
            binding.occupant = occupant;
        }
    }

    pub(in crate::runtime::mount) fn new(
        mount: &MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
    ) -> Self {
        let registry = &mut store.icon_registry;
        let inputs = Self {
            readers: registry.readers.get_or_insert_with(Arc::default).clone(),
            work: Arc::new(Mutex::new(IconWork {
                id: crate::store::next_id(),
                owner: mount.binding_owner(),
                ..Default::default()
            })),
        };
        let mounts = registry.trees.entry(tree.id()).or_default();
        mounts.retain(|mount| mount.strong_count() != 0);
        mounts.push(Arc::downgrade(&inputs.work));
        for (&node, sample) in &mount.bundle.lifecycle.tables.published_icons {
            if let Some(index) = mount.node_index(node) {
                inputs.update(mount, tree, index, Some(sample));
            }
        }
        if let Some(previous) = &mount.bundle.lifecycle.resources.icon_inputs {
            let mut work = lock(&inputs.work);
            for node in &lock(&previous.work).pending {
                if work.bindings.contains_key(node) {
                    work.pending.insert(*node);
                }
            }
        }
        inputs
    }

    pub(in crate::runtime::mount) fn set_binding_owner(&self, owner: MountToken) {
        lock(&self.work).owner = Some(owner);
    }

    pub(in crate::runtime::mount) fn pending(&self) -> bool {
        !lock(&self.work).pending.is_empty()
    }

    pub(in crate::runtime::mount) fn collect(&self, tree: &UiTree, mut visit: impl FnMut(usize)) {
        let mut readers = lock(&self.readers);
        let mut work = lock(&self.work);
        work.prune(tree, &mut readers);
        drop(readers);
        let IconWork {
            pending, bindings, ..
        } = &mut *work;
        for node in pending.drain() {
            if let Some(binding) = bindings.get(&node) {
                visit(binding.index);
            }
        }
    }

    fn update(
        &self,
        mount: &MountedBundle,
        tree: &UiTree,
        index: usize,
        sample: Option<&IconSample>,
    ) {
        let node = mount.bundle.nodes[index].node;
        let mut readers = lock(&self.readers);
        let mut work = lock(&self.work);
        let id = work.id;
        work.pending.remove(&node);
        let next = sample.zip(tree.occupant_id(node));
        if let Some(old) = work.bindings.get_mut(&node) {
            if let Some((sample, occupant)) = next
                && old.sample.name == sample.name
            {
                old.sample.overrides = sample.overrides;
                old.occupant = occupant;
                old.index = index;
                return;
            }
            unsubscribe(&mut readers, id, node, &old.sample.name);
            work.bindings.remove(&node);
        }
        if let Some((sample, occupant)) = next {
            work.removals.get_or_insert_with(|| tree.removal_cursor());
            let Readers { active, spare } = &mut *readers;
            active
                .entry(sample.name.clone())
                .or_insert_with(|| std::mem::take(spare))
                .insert((id, node), Arc::downgrade(&self.work));
            work.bindings.insert(
                node,
                Binding {
                    index,
                    occupant,
                    sample: sample.clone(),
                    fallback: mount.host.inputs.named_icons.get(&sample.name).cloned(),
                },
            );
            let capacity = work.bindings.len();
            work.pending.reserve(capacity);
        }
    }
}

impl Drop for IconInputs {
    fn drop(&mut self) {
        let mut readers = lock(&self.readers);
        lock(&self.work).detach(&mut readers);
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn publish_icon_sample(
        &mut self,
        index: usize,
        tree: &UiTree,
        sample: Option<IconSample>,
    ) {
        let node = self.bundle.nodes[index].node;
        if sample.is_none()
            && !self
                .bundle
                .lifecycle
                .tables
                .published_icons
                .contains_key(&node)
        {
            return;
        }
        if let Some(inputs) = &self.bundle.lifecycle.resources.icon_inputs {
            inputs.update(self, tree, index, sample.as_ref());
        }
        if let Some(sample) = sample {
            self.bundle
                .lifecycle
                .tables
                .published_icons
                .insert(node, sample);
        } else {
            self.bundle.lifecycle.tables.published_icons.remove(&node);
        }
    }
}
