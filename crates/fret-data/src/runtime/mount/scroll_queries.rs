//! Paint-phase subscriptions to scroll progress on the retained tree.

use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};

use fret_core::{NodeId, UiTree, layout::Display, value::UiValue};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::{SmallVec, smallvec};

use super::{FretBundle, MountedBundle, vm};

#[derive(Default)]
pub(super) struct ScrollQueries {
    scopes: FxHashMap<NodeId, Option<NodeId>>,
    portals: FxHashSet<NodeId>,
    readers: FxHashMap<usize, Reader>,
    hosts: FxHashMap<NodeId, SmallVec<[usize; 2]>>,
    revision: u64,
    topology: Option<u64>,
    pub(super) pending: Vec<usize>,
}

struct Reader {
    node: NodeId,
    axes: u8,
    host: Option<NodeId>,
    sample: [f32; 2],
    values: Values,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Site {
    pub(super) instance: Option<usize>,
    pub(super) node: Option<usize>,
    pub(super) dag: u32,
    pub(super) pseudo: u16,
    pub(super) rtl: bool,
}

#[derive(Default)]
pub(super) struct Values {
    samples: Mutex<FxHashMap<Site, Sample>>,
    generation: AtomicU64,
}

struct Sample {
    generation: u64,
    progress: [f32; 2],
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
        axes: u8,
        progress: [f32; 2],
    ) -> Option<UiValue> {
        let values = self
            .samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sample = values.get(&site)?;
        (sample.generation == generation && axis_changes(sample.progress, progress) & axes == 0)
            .then(|| sample.value.clone())
    }

    pub(super) fn record(
        &self,
        site: Site,
        generation: u64,
        progress: [f32; 2],
        value: vm::ValueRef<'_>,
        tree: &vm::Scratch<'_>,
    ) {
        let mut values = self
            .samples
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sample = values.entry(site).or_insert(Sample {
            generation,
            progress,
            value: UiValue::Null,
        });
        if value.store_in(tree, &mut sample.value).is_ok() {
            sample.generation = generation;
            sample.progress = progress;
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

fn axis_changes(previous: [f32; 2], next: [f32; 2]) -> u8 {
    u8::from(previous[0] != next[0]) | (u8::from(previous[1] != next[1]) << 1)
}

impl ScrollQueries {
    pub(super) fn link(mount: &MountedBundle, tree: &UiTree) -> Self {
        let mut queries = Self::default();
        if !mount.bundle.reads_scroll_progress() {
            return queries;
        }
        for (index, node) in mount.nodes.iter().enumerate() {
            let axes = |dag| axes(&mount.bundle, dag);
            let mut reads = 0;
            for prop in &node.props {
                match mount.bundle.string(prop.binding.name) {
                    Some("@scroll_scope:") => {
                        queries.scopes.insert(node.node, None);
                    }
                    Some("@portal:to") => {
                        queries.portals.insert(node.node);
                    }
                    _ => {}
                }
                reads |= axes(prop.binding.dag);
                for guard in &prop.guards {
                    reads |= axes(guard.dag);
                }
            }
            for caller in mount.caller_styles.get(&index).into_iter().flatten() {
                let owner = &mount.rom.owners[&mount.instances[caller.instance].owner];
                for record in &owner.records[caller.record..owner.records[caller.record].end] {
                    if record.tag == super::rom::WHEN
                        && let Some(&guard) = owner.payload(record).first()
                    {
                        reads |= axes(guard);
                    }
                    for binding in owner.refs(record) {
                        reads |= axes(binding.dag);
                    }
                }
            }
            if reads != 0 {
                queries.readers.insert(
                    index,
                    Reader {
                        node: node.node,
                        axes: reads,
                        host: None,
                        sample: [0.0; 2],
                        values: Values::default(),
                    },
                );
            }
        }
        if queries.readers.is_empty() {
            return Self::default();
        }
        queries.rebind(tree);
        queries.revision = tree.scroll_revision();
        queries.topology = Some(tree.scroll_topology_revision());
        for reader in queries.readers.values_mut() {
            reader.sample = reader
                .host
                .map_or([0.0; 2], |host| tree.scroll_progress(host));
        }
        queries.pending.extend(queries.readers.keys().copied());
        queries
    }

    pub(super) fn inputs(&self, index: usize, tree: &UiTree) -> Option<([f32; 2], &Values)> {
        let reader = self.readers.get(&index)?;
        let progress = reader
            .host
            .map_or([0.0; 2], |host| tree.scroll_progress(host));
        Some((progress, &reader.values))
    }

    pub(super) fn invalidate_style_values(&self) {
        for reader in self.readers.values() {
            reader.values.begin(false);
        }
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
                let progress = reader
                    .host
                    .map_or([0.0; 2], |host| tree.scroll_progress(host));
                if reader.sample(progress) {
                    self.pending.push(index);
                }
            }
        } else if let Some(changes) = tree.scroll_changes_since(self.revision) {
            for host in changes {
                if let Some(indices) = self.hosts.get(&host) {
                    let progress = tree.scroll_progress(host);
                    for &index in indices {
                        if self
                            .readers
                            .get_mut(&index)
                            .is_some_and(|reader| reader.sample(progress))
                        {
                            self.pending.push(index);
                        }
                    }
                }
            }
        } else {
            for (&index, reader) in &mut self.readers {
                let progress = reader
                    .host
                    .map_or([0.0; 2], |host| tree.scroll_progress(host));
                if reader.sample(progress) {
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
                if scope.is_none() && self.scopes.contains_key(&node) {
                    scope = Some(node);
                }
                if barrier(node) {
                    break;
                }
            }
            reader.host = direct.or_else(|| {
                let scope = scope?;
                let host = self.scopes.get_mut(&scope)?;
                let resolved = *host
                    .get_or_insert_with(|| first_host(tree, scope, barrier).unwrap_or_default());
                (resolved != NodeId::default()).then_some(resolved)
            });
            if let Some(host) = reader.host {
                self.hosts.entry(host).or_default().push(index);
            }
        }
        self.hosts.retain(|_, readers| !readers.is_empty());
    }
}

impl Reader {
    fn sample(&mut self, progress: [f32; 2]) -> bool {
        let changed = axis_changes(self.sample, progress) & self.axes != 0;
        self.sample = progress;
        changed
    }
}

fn scroll_host(tree: &UiTree, node: NodeId) -> bool {
    tree.node_scrolls(node) && tree.effective_layout_display(node) != Some(Display::None)
}

fn first_host(tree: &UiTree, scope: NodeId, barrier: impl Fn(NodeId) -> bool) -> Option<NodeId> {
    if tree.effective_layout_display(scope) == Some(Display::None) {
        return None;
    }
    let mut stack: SmallVec<[_; 16]> = smallvec![tree.children(scope).iter()];
    while let Some(children) = stack.last_mut() {
        let Some(&child) = children.next() else {
            stack.pop();
            continue;
        };
        if barrier(child)
            || tree.is_exit_snapshot_root(child)
            || tree.effective_layout_display(child) == Some(Display::None)
        {
            continue;
        }
        if tree.node_scrolls(child) {
            return Some(child);
        }
        if !tree.children(child).is_empty() {
            stack.push(tree.children(child).iter());
        }
    }
    None
}

pub(super) fn axes(bundle: &FretBundle, dag: u32) -> u8 {
    bundle.dag(dag).map_or(0, |dag| dag.scroll_axes())
}
