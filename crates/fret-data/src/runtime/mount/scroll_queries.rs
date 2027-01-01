//! Paint-phase subscriptions to retained scroll projections.

use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};

use fret_core::{NodeId, UiTree, layout::Display, value::UiValue};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{FretBundle, MountedBundle, vm};

#[derive(Default)]
pub(super) struct ScrollQueries {
    scopes: FxHashMap<NodeId, Option<NodeId>>,
    portals: FxHashSet<NodeId>,
    readers: FxHashMap<usize, Reader>,
    hosts: FxHashMap<NodeId, SmallVec<[usize; 2]>>,
    traversal: Vec<(NodeId, usize)>,
    revision: u64,
    topology: Option<u64>,
    pub(super) pending: Vec<usize>,
}

struct Reader {
    node: NodeId,
    fields: u8,
    host: Option<NodeId>,
    sample: ScrollSample,
    values: Values,
}

#[derive(Clone, Copy, Default)]
pub(super) struct ScrollSample {
    pub(super) progress: [f32; 2],
    pub(super) can_scroll: [bool; 2],
}

impl ScrollSample {
    fn read(tree: &UiTree, host: Option<NodeId>) -> Self {
        host.map_or_else(Self::default, |host| Self {
            progress: tree.scroll_progress(host),
            can_scroll: tree.can_scroll(host),
        })
    }

    fn changes(self, next: Self) -> u8 {
        u8::from(self.progress[0] != next.progress[0])
            | (u8::from(self.progress[1] != next.progress[1]) << 1)
            | (u8::from(self.can_scroll[0] != next.can_scroll[0]) << 2)
            | (u8::from(self.can_scroll[1] != next.can_scroll[1]) << 3)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Site {
    pub(super) instance: Option<usize>,
    pub(super) node: Option<usize>,
    pub(super) dag: u32,
    pub(super) pseudo: super::style::PseudoBits,
    pub(super) rtl: bool,
}

#[derive(Default)]
pub(super) struct Values {
    samples: Mutex<FxHashMap<Site, Sample>>,
    generation: AtomicU64,
}

struct Sample {
    generation: u64,
    scroll: ScrollSample,
    value: UiValue,
}

impl Values {
    pub(super) fn begin(&self, reuse: bool) -> u64 {
        if reuse {
            self.generation.load(Ordering::Relaxed)
        } else {
            self.generation
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1)
        }
    }

    pub(super) fn sampled(
        &self,
        site: Site,
        generation: u64,
        fields: u8,
        scroll: ScrollSample,
    ) -> Option<UiValue> {
        let values = self
            .samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sample = values.get(&site)?;
        (sample.generation == generation && sample.scroll.changes(scroll) & fields == 0)
            .then(|| sample.value.clone())
    }

    pub(super) fn record(
        &self,
        site: Site,
        generation: u64,
        scroll: ScrollSample,
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
    ) {
        let mut values = self
            .samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sample = values.entry(site).or_insert(Sample {
            generation,
            scroll,
            value: UiValue::Null,
        });
        if value.store_in(tree, &mut sample.value).is_ok() {
            sample.generation = generation;
            sample.scroll = scroll;
        } else {
            values.remove(&site);
        }
    }

    pub(super) fn invalidate(&self, site: Site) {
        self.samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&site);
    }
}

impl ScrollQueries {
    pub(super) fn link(mount: &MountedBundle, tree: &UiTree) -> Self {
        let mut queries = Self::default();
        if !mount.bundle.program.reads_scroll_queries() {
            return queries;
        }
        queries.link_nodes(mount, mount.bundle.nodes.indexed().map(|(i, _)| i));

        queries.rebind(tree);
        queries.revision = tree.scroll_revision();
        queries.topology = Some(tree.scroll_topology_revision());
        for reader in queries.readers.values_mut() {
            reader.sample = ScrollSample::read(tree, reader.host);
        }
        queries.pending.extend(queries.readers.keys().copied());
        queries
    }

    fn link_nodes(&mut self, mount: &MountedBundle, indices: impl Iterator<Item = usize>) {
        for index in indices {
            let node = &mount.bundle.nodes[index];
            let fields = |dag| fields(&mount.bundle.program, dag);
            let mut reads = 0;
            for prop in node.props() {
                match mount.bundle.program.string(prop.binding.name) {
                    Some("@scroll_scope:") => {
                        self.scopes.insert(node.node, None);
                    }
                    Some("@portal:to") => {
                        self.portals.insert(node.node);
                    }
                    _ => {}
                }
                reads |= fields(prop.binding.dag);
                for guard in &prop.guards {
                    reads |= fields(guard.dag);
                }
            }
            for caller in mount
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .get(&index)
                .into_iter()
                .flatten()
            {
                let owner =
                    &mount.bundle.rom.owners[&mount.bundle.instances[caller.instance].owner];
                for record in &owner.records[caller.record..owner.records[caller.record].end] {
                    if record.tag == super::rom::WHEN
                        && let Some(&guard) = owner.payload(record).first()
                    {
                        reads |= fields(guard);
                    }
                    for binding in owner.refs(record) {
                        reads |= fields(binding.dag);
                    }
                }
            }
            if reads != 0 {
                self.readers.insert(
                    index,
                    Reader {
                        node: node.node,
                        fields: reads,
                        host: None,
                        sample: ScrollSample::default(),
                        values: Values::default(),
                    },
                );
            }
        }
    }
    pub(super) fn unlink(&mut self, nodes: &super::Slots<super::Retained>, removed: &[usize]) {
        for &i in removed {
            let id = nodes[i].node;
            self.scopes.remove(&id);
            self.portals.remove(&id);
            self.readers.remove(&i);
        }
        self.pending.retain(|i| self.readers.contains_key(i));
        self.topology = None;
    }
    pub(super) fn attach(&mut self, mount: &MountedBundle, tree: &UiTree, indices: &[usize]) {
        self.link_nodes(mount, indices.iter().copied());
        self.collect(tree);
    }
    pub(super) fn inputs(&self, index: usize, tree: &UiTree) -> Option<(ScrollSample, &Values)> {
        let reader = self.readers.get(&index)?;
        Some((ScrollSample::read(tree, reader.host), &reader.values))
    }

    pub(super) fn recycle(&self, index: usize) {
        if let Some(reader) = self.readers.get(&index) {
            reader.values.begin(false);
        }
    }

    pub(super) fn invalidate_style_values(&self) {
        for reader in self.readers.values() {
            reader.values.begin(false);
        }
    }

    /// A permutation preserves parent links and direct scroll ancestors. Only a
    /// scope whose first scroll host lies below the reordered parent can change.
    pub(super) fn reorder_virtual_rows(
        &mut self,
        tree: &mut UiTree,
        parent: NodeId,
        order: &[NodeId],
    ) -> Result<(), fret_core::TreeError> {
        let before = tree.scroll_topology_revision();
        tree.reorder_children(parent, order)?;
        let after = tree.scroll_topology_revision();
        if self.topology == Some(before)
            && after == before.wrapping_add(1)
            && !self.permutation_affects_scope(tree, parent)
        {
            // Never consume a pre-existing topology change or a scroll sample.
            self.topology = Some(after);
        }
        Ok(())
    }

    fn permutation_affects_scope(&self, tree: &UiTree, parent: NodeId) -> bool {
        if self.scopes.is_empty() {
            return false;
        }
        for node in std::iter::successors(Some(parent), |&node| tree.parent(node)) {
            if let Some(host) = self.scopes.get(&node) {
                return host.is_some_and(|id| {
                    id != NodeId::default()
                        && std::iter::successors(tree.parent(id), |&id| tree.parent(id))
                            .any(|ancestor| ancestor == parent)
                });
            }
            if self.portals.contains(&node)
                || tree.portal_host(node).is_some()
                || scroll_host(tree, node)
            {
                break;
            }
        }
        false
    }

    pub(super) fn needs_sync(&self, tree: &UiTree) -> bool {
        !self.readers.is_empty()
            && (self.revision != tree.scroll_revision()
                || self.topology != Some(tree.scroll_topology_revision())
                || !self.pending.is_empty())
    }

    pub(super) fn collect(&mut self, tree: &UiTree) {
        if !self.needs_sync(tree) {
            return;
        }
        let topology = tree.scroll_topology_revision();
        if self.topology != Some(topology) {
            self.rebind(tree);
            self.topology = Some(topology);
            for (&index, reader) in &mut self.readers {
                if reader.sample(ScrollSample::read(tree, reader.host)) {
                    self.pending.push(index);
                }
            }
        } else if let Some(changes) = tree.scroll_changes_since(self.revision) {
            for host in changes {
                if let Some(indices) = self.hosts.get(&host) {
                    let sample = ScrollSample::read(tree, Some(host));
                    for &index in indices {
                        if self
                            .readers
                            .get_mut(&index)
                            .is_some_and(|reader| reader.sample(sample))
                        {
                            self.pending.push(index);
                        }
                    }
                }
            }
        } else {
            for (&index, reader) in &mut self.readers {
                if reader.sample(ScrollSample::read(tree, reader.host)) {
                    self.pending.push(index);
                }
            }
        }
        self.revision = tree.scroll_revision();
    }

    fn rebind(&mut self, tree: &UiTree) {
        let barrier = |node| self.portals.contains(&node) || tree.portal_host(node).is_some();
        for readers in self.hosts.values_mut() {
            readers.clear();
        }
        for host in self.scopes.values_mut() {
            *host = None;
        }
        for (&index, reader) in &mut self.readers {
            if tree.is_exiting_snapshot(reader.node) {
                reader.host = None;
                continue;
            }
            let mut scope = None;
            let mut direct = None;
            for node in std::iter::successors(Some(reader.node), |&node| tree.parent(node)) {
                if scroll_host(tree, node) {
                    direct = Some(node);
                    break;
                }
                if self.scopes.contains_key(&node) {
                    scope = Some(node);
                    break;
                }
                if barrier(node) {
                    break;
                }
            }
            reader.host = direct.or_else(|| {
                let scope = scope?;
                let resolved = self.scopes[&scope].unwrap_or_else(|| {
                    let host = first_host(tree, scope, &mut self.traversal, |child| {
                        barrier(child) || self.scopes.contains_key(&child)
                    })
                    .unwrap_or_default();
                    self.scopes.insert(scope, Some(host));
                    host
                });
                (resolved != NodeId::default()).then_some(resolved)
            });
            if let Some(host) = reader.host {
                self.hosts.entry(host).or_default().push(index);
            }
        }
        // Keep spilled reader buffers across transient visibility changes.
        self.hosts.retain(|host, _| tree.kind(*host).is_some());
    }
}

impl Reader {
    fn sample(&mut self, sample: ScrollSample) -> bool {
        let changed = self.sample.changes(sample) & self.fields != 0;
        self.sample = sample;
        changed
    }
}

fn scroll_host(tree: &UiTree, node: NodeId) -> bool {
    tree.node_scrolls(node) && tree.is_painted(node)
}

fn first_host(
    tree: &UiTree,
    scope: NodeId,
    stack: &mut Vec<(NodeId, usize)>,
    barrier: impl Fn(NodeId) -> bool,
) -> Option<NodeId> {
    if !tree.is_painted(scope) {
        return None;
    }
    stack.clear();
    stack.push((scope, 0));
    while let Some((node, index)) = stack.last_mut() {
        let Some(&child) = tree.children(*node).get(*index) else {
            stack.pop();
            continue;
        };
        *index += 1;
        if barrier(child)
            || tree.is_exit_snapshot_root(child)
            || tree.effective_layout_display(child) == Some(Display::None)
        {
            continue;
        }
        if scroll_host(tree, child) {
            return Some(child);
        }
        if !tree.children(child).is_empty() {
            stack.push((child, 0));
        }
    }
    None
}

pub(super) fn fields(bundle: &FretBundle, dag: u32) -> u8 {
    bundle.dag(dag).map_or(0, |dag| dag.scroll_fields())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::NodeKind;

    #[test]
    fn virtual_rotation_preserves_unrelated_readers_and_pending_topology() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, Default::default());
        let viewport = tree
            .spawn_child(root, NodeKind::Box, Default::default())
            .unwrap();
        let a = tree
            .spawn_child(viewport, NodeKind::Box, Default::default())
            .unwrap();
        let b = tree
            .spawn_child(viewport, NodeKind::Box, Default::default())
            .unwrap();
        let sibling = tree
            .spawn_child(root, NodeKind::Box, Default::default())
            .unwrap();
        let mut queries = ScrollQueries::default();
        queries.readers.insert(
            0,
            Reader {
                node: sibling,
                fields: 1,
                host: None,
                sample: ScrollSample::default(),
                values: Values::default(),
            },
        );
        queries.scopes.insert(sibling, None);
        queries.collect(&tree);
        assert!(!queries.needs_sync(&tree));
        queries
            .reorder_virtual_rows(&mut tree, viewport, &[b, a])
            .unwrap();
        assert!(!queries.needs_sync(&tree));
        // An ancestor scope may select a different first host after rotation.
        queries.scopes.insert(root, Some(b));
        queries
            .reorder_virtual_rows(&mut tree, viewport, &[a, b])
            .unwrap();
        assert!(queries.needs_sync(&tree));
        queries.collect(&tree);
        tree.reorder_children(root, &[sibling, viewport]).unwrap();
        queries
            .reorder_virtual_rows(&mut tree, viewport, &[b, a])
            .unwrap();
        assert!(queries.needs_sync(&tree));
    }
}
