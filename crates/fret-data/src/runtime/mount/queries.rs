//! Rendered ancestor container dependencies and their retained style subscriptions.

use std::collections::BTreeMap;

use fret_core::{
    NodeId, UiTree,
    layout::{
        ContainerBreakpoint, ContainerComparison, ContainerPredicate, ContainerQueryLayout,
        ContainerQueryRule, ContainerQueryScope, LayoutAxis, Length, ViewportMetrics,
    },
};
use fret_loader::{
    OP_BRANCH_FALSE, OP_CONST_SCALAR, OP_EQ_NE_CMP, OP_LOAD_CONTAINER, OP_LOAD_PSEUDO_STATE,
    OP_LOAD_TOKEN, OP_PHI_MERGE, OP_PURE_ARITH, TY_BOOL_ID, TY_LENGTH_ID,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::{
    BundleError, DataStore, FretBundle, MountLimitResource, MountedBundle, QUOTA, dirty,
    mount_error, pools, reload::PriorState, rom, style, tree_error, vm,
};
use crate::runtime::bundle::{ConstantValue, Dag};

#[derive(Default)]
pub(super) struct Queries {
    subscribers: BTreeMap<usize, Subscriber>,
    scopes: BTreeMap<NodeId, Scope>,
    layout_revision: u64,
    needs_refresh: bool,
    staged_extents: FxHashMap<NodeId, StagedExtents>,
    definition_scratch: Definition,
}

struct StagedExtents {
    axes: [bool; 2],
    size: [Option<f32>; 2],
}

struct Subscriber {
    hosts: [Option<NodeId>; 2],
    declarations: Vec<Declaration>,
}

struct Declaration {
    property: usize,
    tests: SmallVec<[Test; 2]>,
    conjunction_host: Option<NodeId>,
    projection: Option<Projection>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Projection {
    breakpoint: u8,
    // A staged definition can be published directly after rebinding its node IDs.
    native_layout: vm::VmResult<bool>,
}

struct Subscription {
    node: usize,
    bits: u8,
}

#[derive(Default)]
struct Scope {
    definition: Option<ContainerQueryScope>,
    subscribers: Vec<Subscription>,
    mask: Option<u8>,
    settled: [Option<f32>; 2],
    exact_readers: Vec<(usize, u8)>,
    needs_refresh: bool,
}

impl Scope {
    fn changed_axes(&self, next: [Option<f32>; 2]) -> u8 {
        [0, 1].into_iter().fold(0u8, |bits, axis| {
            bits | (u8::from(self.settled[axis] != next[axis]) << axis)
        })
    }

    fn changed_breakpoints(&self, mask: u8) -> u8 {
        self.mask.map_or(u8::MAX, |previous| previous ^ mask)
    }

    fn has_pending_readers(&self, tree: &UiTree, host: NodeId) -> bool {
        (!self.exact_readers.is_empty() && {
            let axes = self.changed_axes(tree.container_query_extents(host));
            self.exact_readers.iter().any(|&(_, mask)| mask & axes != 0)
        }) || tree.container_query_matches(host).is_some_and(|mask| {
            let changed = self.changed_breakpoints(mask);
            self.subscribers
                .iter()
                .any(|subscriber| subscriber.bits & changed != 0)
        })
    }
}

#[derive(Default)]
struct Definition {
    scope: ContainerQueryScope,
    subscriptions: Vec<u8>,
    projections: Vec<(usize, usize, Option<Projection>)>,
}

#[derive(Clone, Copy)]
struct Test {
    axis: usize,
    comparison: ContainerComparison,
    threshold: Threshold,
}

#[derive(Clone, Copy)]
enum Threshold {
    Literal(u64),
    Token { schema: u16, slot: u16 },
}

impl Definition {
    fn register(&mut self, breakpoint: ContainerBreakpoint) -> Result<u8, BundleError> {
        let breakpoints = &mut self.scope.breakpoints;
        if let Some(index) = breakpoints.iter().position(|value| *value == breakpoint) {
            return Ok(index as u8);
        }
        MountLimitResource::ContainerBreakpoints.check(breakpoints.len() + 1, u8::BITS as usize)?;
        let index = breakpoints.len() as u8;
        breakpoints.push(breakpoint);
        Ok(index)
    }
}

impl Queries {
    // Reload installs the prepared rules directly. Replay only their guard
    // failures, using the live IDs assigned before subscriber indices rebase.
    pub(super) fn publish_guard_faults(
        &self,
        nodes: &super::Slots<super::Retained>,
        faults: &mut style::LowerFaults,
    ) {
        for (&index, subscriber) in &self.subscribers {
            for declaration in &subscriber.declarations {
                if let Some(Projection {
                    native_layout: Err(fault),
                    ..
                }) = declaration.projection
                {
                    faults.guard(nodes[index].node, fault);
                }
            }
        }
    }

    pub(super) fn clear_staged_extents(&mut self) {
        self.staged_extents.clear();
    }

    pub(super) fn admit_rebind(
        &self,
        staged_node: impl Fn(usize) -> NodeId,
        route: impl Fn(NodeId) -> Option<NodeId>,
        frozen_contents: impl Fn(NodeId) -> bool,
    ) -> Result<(), BundleError> {
        // The staged definitions have already passed set_container_query_scope.
        // A host layer can split that route, and an exit can keep its old style.
        for (&index, subscriber) in &self.subscribers {
            let target = route(staged_node(index));
            if subscriber
                .hosts
                .into_iter()
                .flatten()
                .any(|host| route(host) != target)
            {
                return Err(tree_error(fret_core::TreeError::InvalidContainerQuery));
            }
        }
        for (&host, scope) in &self.scopes {
            if let Some(definition) = &scope.definition
                && (frozen_contents(host)
                    || definition.rules.iter().any(|rule| {
                        rule.layout().display.is_some() && frozen_contents(rule.target())
                    }))
            {
                return Err(tree_error(fret_core::TreeError::InvalidContainerQuery));
            }
        }
        Ok(())
    }

    pub(super) fn rebind(
        &mut self,
        live: impl Fn(NodeId) -> NodeId,
        previous: &Self,
        tree: &mut UiTree,
    ) -> Result<Vec<NodeId>, BundleError> {
        self.staged_extents = FxHashMap::default();
        for subscriber in self.subscribers.values_mut() {
            subscriber.hosts = subscriber.hosts.map(|host| host.map(&live));
            for declaration in &mut subscriber.declarations {
                declaration.conjunction_host = declaration.conjunction_host.map(&live);
            }
        }
        let mut install = Vec::new();
        for (staged, mut scope) in std::mem::take(&mut self.scopes) {
            let host = live(staged);
            if let Some(definition) = &mut scope.definition {
                for rule in &mut definition.rules {
                    *rule = rule.with_target(live(rule.target()));
                }
            }
            if let Some(prior) = previous.scopes.get(&host) {
                scope.settled = prior.settled;
                if scope.definition == prior.definition {
                    scope.mask = prior.mask;
                    self.scopes.insert(host, scope);
                    continue;
                }
            }
            install.push(host);
            self.scopes.insert(host, scope);
        }
        for (&host, prior) in &previous.scopes {
            if prior.definition.is_some()
                && tree.kind(host).is_some()
                && self.scopes.get(&host).map(|scope| &scope.definition) != Some(&prior.definition)
            {
                tree.set_container_query_scope(host, None)
                    .map_err(tree_error)?;
            }
        }
        self.layout_revision = previous.layout_revision;
        Ok(install)
    }

    pub(super) fn publish_rebound(
        &self,
        tree: &mut UiTree,
        hosts: Vec<NodeId>,
    ) -> Result<(), BundleError> {
        for host in hosts {
            tree.set_container_query_scope(host, self.scopes[&host].definition.clone())
                .map_err(tree_error)?;
        }
        Ok(())
    }

    pub(super) fn record_projected_layout(&mut self, tree: &UiTree) {
        self.layout_revision = tree.settled_layout_revision();
        for (&host, scope) in &mut self.scopes {
            scope.mask = tree.container_query_matches(host);
            if !scope.exact_readers.is_empty() {
                scope.settled = tree.container_query_extents(host);
            }
        }
    }

    pub(super) fn has_subscribers(&self) -> bool {
        !self.subscribers.is_empty()
    }

    pub(super) fn has_subscriber(&self, node: usize) -> bool {
        self.subscribers.contains_key(&node)
    }

    pub(super) fn crosses_scope(
        &self,
        affected: &rustc_hash::FxHashSet<usize>,
        mount: &MountedBundle,
    ) -> bool {
        affected.iter().any(|&index| {
            self.hosts(index)
                .into_iter()
                .flatten()
                .any(|id| !mount.node_index(id).is_some_and(|i| affected.contains(&i)))
                || self
                    .scopes
                    .get(&mount.bundle.nodes[index].node)
                    .is_some_and(|scope| {
                        scope
                            .subscribers
                            .iter()
                            .any(|s| !affected.contains(&s.node))
                            || scope
                                .exact_readers
                                .iter()
                                .any(|(i, _)| !affected.contains(i))
                    })
        })
    }
    pub(super) fn extract_scope(
        &mut self,
        indices: &[usize],
        nodes: &super::Slots<super::Retained>,
    ) -> Self {
        let mut old = Self {
            layout_revision: self.layout_revision,
            ..Default::default()
        };
        for &i in indices {
            if self.subscribers.is_empty() && self.scopes.is_empty() {
                break;
            }
            if let Some(sub) = self.subscribers.remove(&i) {
                old.subscribers.insert(i, sub);
            }
            let id = nodes[i].node;
            if let Some(host) = self.scopes.remove(&id) {
                old.scopes.insert(id, host);
            }
        }
        old
    }
    pub(super) fn merge_scope(&mut self, scope: Self) {
        self.scopes.extend(scope.scopes);
        self.subscribers.extend(scope.subscribers);
        self.needs_refresh |= scope.needs_refresh;
    }
    pub(super) fn rebase(&mut self, live_index: impl Fn(usize) -> usize) {
        if self.scopes.is_empty() {
            return;
        }
        self.subscribers = crate::collect_btree_map(
            std::mem::take(&mut self.subscribers)
                .into_iter()
                .map(|(index, subscriber)| (live_index(index), subscriber)),
        );
        for scope in self.scopes.values_mut() {
            for subscription in &mut scope.subscribers {
                subscription.node = live_index(subscription.node);
            }
            for (index, _) in &mut scope.exact_readers {
                *index = live_index(*index);
            }
        }
    }

    pub(super) fn projection(
        &self,
        node: usize,
        property: usize,
        tree: &UiTree,
    ) -> (bool, Option<bool>) {
        let Some(declaration) = self.subscribers.get(&node).and_then(|subscriber| {
            let index = subscriber
                .declarations
                .binary_search_by_key(&property, |declaration| declaration.property)
                .ok()?;
            subscriber.declarations.get(index)
        }) else {
            return (false, None);
        };
        let Some(projection) = declaration.projection else {
            return (false, None);
        };
        let matched = declaration
            .conjunction_host
            .and_then(|host| tree.container_query_matches(host))
            .map(|mask| mask & (1 << projection.breakpoint) != 0);
        // A failed native rule is disabled. Its fault belongs to the definition
        // refresh, never to a later paint pass or an inspector read.
        (projection.native_layout.unwrap_or(true), matched)
    }

    pub(super) fn extents(&self, index: usize, tree: &UiTree) -> [Option<f32>; 2] {
        read_extents(tree, self.hosts(index))
    }

    pub(super) fn hosts(&self, index: usize) -> [Option<NodeId>; 2] {
        self.subscribers
            .get(&index)
            .map_or([None; 2], |subscriber| subscriber.hosts)
    }

    pub(super) fn collect_matches(&mut self, tree: &UiTree, dirty: &mut dirty::Invalidation) {
        let revision = tree.settled_layout_revision();
        if self.layout_revision == revision {
            return;
        }
        self.layout_revision = revision;
        for (&host, scope) in &mut self.scopes {
            if !scope.exact_readers.is_empty() {
                let next = tree.container_query_extents(host);
                let axes = scope.changed_axes(next);
                scope.settled = next;
                for &(node, mask) in &scope.exact_readers {
                    if axes & mask != 0 {
                        dirty.mark_node(node);
                    }
                }
            }
            let Some(mask) = tree.container_query_matches(host) else {
                continue;
            };
            let changed = scope.changed_breakpoints(mask);
            scope.mask = Some(mask);
            for subscriber in &scope.subscribers {
                if subscriber.bits & changed != 0 {
                    dirty.mark_node(subscriber.node);
                }
            }
        }
    }

    pub(super) fn definition_inputs(
        &self,
        mount: &MountedBundle,
        index: usize,
        mut link: impl FnMut(usize, u32),
    ) -> Option<(SmallVec<[pools::Address; 2]>, u8)> {
        let subscriber = self.subscribers.get(&index)?;
        let node = &mount.bundle.nodes[index];
        let mut alignment = false;
        for declaration in &subscriber.declarations {
            let prop = &node.props()[declaration.property];
            let name = mount
                .bundle
                .program
                .string(prop.binding.name)
                .unwrap_or_default();
            let native = declaration.conjunction_host.is_some()
                && style::is_query_layout(name, &node.tag)
                && container_axes(&mount.bundle.program, prop.binding.dag) == 0;
            alignment |= native && matches!(name, "align_x" | "align_y");
            if native {
                link(node.prop_instance(prop), prop.binding.dag);
            }
            if native {
                for guard in &prop.guards {
                    if !style::container_condition(&mount.bundle.program, guard.dag) {
                        link(guard.instance, guard.dag);
                    }
                }
            }
        }
        if alignment {
            for prop in node.props() {
                if matches!(
                    mount.bundle.program.string(prop.binding.name),
                    Some("dir" | "axis")
                ) {
                    link(node.prop_instance(prop), prop.binding.dag);
                    for guard in &prop.guards {
                        if !style::container_condition(&mount.bundle.program, guard.dag) {
                            link(guard.instance, guard.dag);
                        }
                    }
                }
            }
        }
        let mut tokens = SmallVec::new();
        let mut units = 0;
        for test in subscriber
            .declarations
            .iter()
            .flat_map(|declaration| &declaration.tests)
        {
            match test.threshold {
                Threshold::Literal(bits) => units |= dirty::length_units(bits),
                Threshold::Token { schema, slot } => {
                    tokens.push((schema, slot));
                    if schema >= 2 {
                        units |= dirty::ALL_UNITS;
                    }
                }
            }
        }
        Some((tokens, units))
    }

    pub(super) fn invalidate_definitions(&mut self, index: usize) {
        if let Some(subscriber) = self.subscribers.get(&index) {
            for host in subscriber.hosts.into_iter().flatten() {
                if let Some(scope) = self.scopes.get_mut(&host) {
                    scope.needs_refresh = true;
                    self.needs_refresh = true;
                }
            }
        }
    }

    fn define_scope(
        &self,
        mount: &MountedBundle,
        tree: &mut UiTree,
        store: &DataStore,
        (host, scope): (NodeId, &Scope),
        next: &mut Definition,
        mut dirty: Option<&mut dirty::Invalidation>,
    ) -> Result<(), BundleError> {
        next.scope.breakpoints.clear();
        next.scope.rules.clear();
        next.subscriptions.clear();
        next.projections.clear();
        let (view, _) = query_units(mount.host.environment);
        for subscription in &scope.subscribers {
            let index = subscription.node;
            let density = mount.hud_density(Some(index), mount.host.environment);
            let _capture = dirty
                .as_deref_mut()
                .and_then(|d| d.query_capture(mount, index));
            let node = &mount.bundle.nodes[index];
            let subscriber = self.subscribers.get(&index).ok_or(rom::INVALID)?;
            let present = tree.kind(node.node).is_some() && !tree.is_exiting_snapshot(node.node);
            let layouts = if present {
                subscriber.layouts(mount, tree, store, index, density)
            } else {
                SmallVec::new()
            };
            let mut bits = 0;
            for (ordinal, declaration) in subscriber.declarations.iter().enumerate() {
                let prop = &node.props()[declaration.property];
                let inputs = style::Inputs::app(
                    mount,
                    store,
                    Some(node.prop_instance(prop)),
                    Some(index),
                    Some(tree),
                );
                let resolve = |test: &Test| {
                    test.resolve(&inputs, view, density)
                        .ok_or_else(invalid_comparison)
                };
                if declaration.conjunction_host == Some(host) {
                    let projection = if present {
                        let [first, tail @ ..] = declaration.tests.as_slice() else {
                            return Err(rom::INVALID.into());
                        };
                        let breakpoint = next.register(ContainerBreakpoint::new(
                            resolve(first)?,
                            tail.first().map(resolve).transpose()?,
                        ))?;
                        let layout = layouts.get(ordinal).copied().unwrap_or_default();
                        let native_layout = layout != ContainerQueryLayout::default();
                        // Spacer sizing is published by the mount after native layout
                        // resolves the parent's flow axis.
                        if !native_layout
                            || layout.flow_axis.is_some() && has_spacer(mount, tree, node.node)
                        {
                            bits |= 1 << breakpoint;
                        }
                        let enabled = if native_layout {
                            style::plain_gates_pass(mount, &prop.guards, store, tree, index)
                        } else {
                            Ok(false)
                        };
                        if enabled == Ok(true) {
                            next.scope.rules.push(ContainerQueryRule::new(
                                breakpoint,
                                node.node,
                                u32::try_from(declaration.property).map_err(|_| QUOTA)?,
                                layout,
                            ));
                        }
                        Some(Projection {
                            breakpoint,
                            native_layout: enabled.map(|_| native_layout),
                        })
                    } else {
                        None
                    };
                    next.projections.push((index, ordinal, projection));
                } else if present && declaration.conjunction_host.is_none() {
                    for test in &declaration.tests {
                        if subscriber.hosts[test.axis] == Some(host) {
                            bits |= 1
                                << next.register(ContainerBreakpoint::new(resolve(test)?, None))?;
                        }
                    }
                }
            }
            next.subscriptions.push(bits);
        }
        Ok(())
    }
}

impl Subscriber {
    fn layouts(
        &self,
        mount: &MountedBundle,
        tree: &mut UiTree,
        store: &DataStore,
        index: usize,
        density: vm::UnitScale,
    ) -> SmallVec<[ContainerQueryLayout; 4]> {
        let node = &mount.bundle.nodes[index];
        let name = |declaration: &Declaration| {
            mount
                .bundle
                .program
                .string(node.props()[declaration.property].binding.name)
                .unwrap_or_default()
        };
        // The ordinary projection owns partial padding, whose edges cascade independently.
        let partial_padding = node.props().iter().any(|prop| {
            mount
                .bundle
                .program
                .string(prop.binding.name)
                .is_some_and(|name| name.starts_with("pad_"))
        });
        let mut base = None;
        let mut normal_axes = 0;
        let mut size_declared = false;
        let mut normal_padding = partial_padding;
        let mut normal_gap = 0u8;
        let mut normal_fit_tolerance = false;
        let mut dynamic_flow_axis = false;
        let mut layouts: SmallVec<[ContainerQueryLayout; 4]> = self
            .declarations
            .iter()
            .map(|declaration| {
                let prop = &node.props()[declaration.property];
                let name = name(declaration);
                dynamic_flow_axis |= matches!(name, "dir" | "axis");
                let layout = if declaration.conjunction_host.is_some()
                    && style::is_query_layout(name, &node.tag)
                    && !(partial_padding && matches!(name, "pad" | "padding"))
                    && !mount
                        .bundle
                        .lifecycle
                        .structure
                        .caller_styles
                        .contains_key(&index)
                    && container_axes(&mount.bundle.program, prop.binding.dag) == 0
                {
                    let base =
                        base.get_or_insert_with(|| tree.style(node.node).unwrap_or_default());
                    let inputs = style::Inputs::app(
                        mount,
                        store,
                        Some(node.prop_instance(prop)),
                        Some(index),
                        Some(tree),
                    );
                    vm::evaluate_with(
                        &mount.bundle.program,
                        prop.binding.dag,
                        &inputs,
                        tree,
                        |output, _| style::container_layout(base, name, output.value(), density),
                    )
                    .unwrap_or_default()
                } else {
                    ContainerQueryLayout::default()
                };
                size_declared |= name == "size";
                if layout == ContainerQueryLayout::default() {
                    normal_axes |= size_axes(name);
                    normal_padding |= matches!(name, "pad" | "padding");
                    normal_gap |= gap_axes(name);
                    normal_fit_tolerance |= name == "fit_tolerance";
                }
                layout
            })
            .collect();
        // Overlapping sizes use a single cascade when any declaration needs a node-local calc.
        if normal_axes != 0 {
            let normal_axes = if size_declared { 3 } else { normal_axes };
            for (layout, declaration) in layouts.iter_mut().zip(&self.declarations) {
                if size_axes(name(declaration)) & normal_axes != 0 {
                    *layout = ContainerQueryLayout::default();
                }
            }
        }
        if normal_padding {
            for layout in &mut layouts {
                layout.padding = None;
            }
        }
        if normal_fit_tolerance {
            for layout in &mut layouts {
                layout.fit_tolerance = None;
            }
        }
        if normal_gap != 0 {
            for (layout, declaration) in layouts.iter_mut().zip(&self.declarations) {
                if gap_axes(name(declaration)) & normal_gap != 0 {
                    layout.gap = None;
                    layout.row_gap = None;
                    layout.column_gap = None;
                }
            }
        }
        // When a container query mutates `dir`/`axis` on the same node, axis-dependent
        // alignment must cascade against the final effective flow axis rather than `base`.
        if dynamic_flow_axis {
            for (layout, declaration) in layouts.iter_mut().zip(&self.declarations) {
                if matches!(
                    name(declaration),
                    "align_x" | "align_y" | "align" | "distribute"
                ) {
                    *layout = ContainerQueryLayout::default();
                }
            }
        }
        layouts
    }
}

// Only visit the effective children of this flow, including transparent groups.
fn has_spacer(mount: &MountedBundle, tree: &UiTree, parent: NodeId) -> bool {
    let mut pending = SmallVec::<[NodeId; 4]>::new();
    pending.push(parent);
    while let Some(group) = pending.pop() {
        for &child in tree.children(group) {
            if tree.layout_parent(child) != Some(group) {
                continue;
            }
            if tree.effective_layout_display(child) == Some(fret_core::layout::Display::Contents) {
                pending.push(child);
            } else if mount
                .node_index(child)
                .is_some_and(|index| mount.bundle.nodes[index].tag == "spacer")
            {
                return true;
            }
        }
    }
    false
}

fn gap_axes(name: &str) -> u8 {
    match name {
        "gap" => 3,
        "gap_x" | "column_gap" => 1,
        "gap_y" | "row_gap" => 2,
        _ => 0,
    }
}

fn size_axes(name: &str) -> u8 {
    match name {
        "w" => 1,
        "h" => 2,
        "size" => 3,
        _ => 0,
    }
}

pub(super) fn read_extents(tree: &UiTree, hosts: [Option<NodeId>; 2]) -> [Option<f32>; 2] {
    std::array::from_fn(|axis| tree.container_query_extents(hosts[axis]?)[axis])
}

pub(super) fn extent_input(extents: [Option<f32>; 2], axis: u16) -> Option<vm::Input<'static>> {
    let extent = extents.get(usize::from(axis)).copied().flatten()?;
    Some(vm::Input::Bits(
        u64::from(fret_loader::LEN_TAG_PX) << 32 | u64::from(extent.to_bits()),
    ))
}

pub(super) fn extent_root_font_size(
    environment: Option<crate::SurfaceEnvironment>,
    extents: [Option<f32>; 2],
    default_root_font_size: bool,
) -> Option<f32> {
    environment
        .map(|env| env.viewport.root_font_size())
        .or_else(|| {
            (default_root_font_size || extents.iter().any(Option::is_some))
                .then(|| query_units(None).0.root_font_size())
        })
}

pub(super) fn container_axes(bundle: &FretBundle, dag: u32) -> u8 {
    let Some(dag) = bundle.dag(dag) else { return 0 };
    dag.sources()
        .filter(|source| source.opcode == OP_LOAD_CONTAINER && source.a < 2)
        .fold(0, |axes, source| axes | (1 << source.a))
}

impl MountedBundle {
    pub(super) fn structure_reads_external_container(
        &self,
        expansion: &super::build::Members,
    ) -> bool {
        let reads = |dag| container_axes(&self.bundle.program, dag) != 0;
        let nodes = std::cell::OnceCell::new();
        let contains = |index| {
            nodes
                .get_or_init(|| {
                    expansion
                        .nodes
                        .iter()
                        .copied()
                        .collect::<rustc_hash::FxHashSet<_>>()
                })
                .contains(&index)
        };
        expansion
            .branches
            .iter()
            .map(|&i| &self.bundle.branches[i])
            .any(|branch| branch.dags(self).any(reads) && !branch.parent.is_some_and(contains))
            || expansion
                .loops
                .iter()
                .map(|&i| &self.bundle.loop_dags[i])
                .any(|read| reads(read.dag) && !read.theme_parent.is_some_and(contains))
    }

    pub(super) fn has_container_events(&self) -> bool {
        self.bundle
            .lifecycle
            .events
            .event_sites
            .iter()
            .any(|site| self.event_site_container_axes(site) != 0)
    }

    pub(super) fn has_container_readers(&self) -> bool {
        self.has_container_events() || self.has_container_projection_readers()
    }

    pub(super) fn has_container_projection_readers(&self) -> bool {
        let reads = |dag| container_axes(&self.bundle.program, dag) != 0;
        self.bundle
            .branches
            .iter()
            .any(|branch| branch.dags(self).any(reads))
            || self.bundle.nodes.iter().any(|node| {
                node.props().iter().any(|prop| {
                    reads(prop.binding.dag) || prop.guards.iter().any(|guard| reads(guard.dag))
                })
            })
    }

    pub(super) fn stage_container_extents(
        &mut self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
        (prior, live): (&PriorState<'_>, &UiTree),
    ) {
        let axes = self.container_axes_at(index, tree, store);
        if axes == [false; 2] {
            return;
        }
        let node = &self.bundle.nodes[index];
        let size = prior
            .node(node)
            .filter(|&id| live.key(id) == tree.key(node.node))
            .map(|id| live.container_query_extents(id))
            .unwrap_or_default();
        self.bundle
            .lifecycle
            .queries
            .staged_extents
            .insert(node.node, StagedExtents { axes, size });
    }

    pub(super) fn query_extents(&self, index: usize, tree: &UiTree) -> [Option<f32>; 2] {
        if self.bundle.lifecycle.queries.staged_extents.is_empty() {
            return self.bundle.lifecycle.queries.extents(index, tree);
        }
        // During expansion, the candidate's enclosing hosts are available before
        // their subscribers have been installed.
        let mut extents = [None; 2];
        let mut resolved = [false; 2];
        for index in self.query_ancestors(index) {
            if let Some(sample) = self
                .bundle
                .lifecycle
                .queries
                .staged_extents
                .get(&self.bundle.nodes[index].node)
            {
                for axis in 0..2 {
                    if !resolved[axis] && sample.axes[axis] {
                        resolved[axis] = true;
                        extents[axis] = sample.size[axis];
                    }
                }
                if resolved == [true; 2] {
                    break;
                }
            }
        }
        extents
    }

    pub(super) fn has_pending_container_query_feedback(
        &self,
        tree: &UiTree,
        surface: NodeId,
    ) -> bool {
        self.bundle.root != NodeId::default()
            && self.host.tree == tree.id()
            && self.bundle.lifecycle.queries.layout_revision != tree.settled_layout_revision()
            && self
                .bundle
                .lifecycle
                .queries
                .scopes
                .iter()
                .any(|(&host, scope)| {
                    tree.kind(host).is_some()
                        && scope.has_pending_readers(tree, host)
                        && (tree.interaction_root(host) == surface
                            || std::iter::successors(Some(host), |&node| tree.parent(node))
                                .any(|node| node == surface))
                })
    }

    #[doc(hidden)]
    pub fn has_pending_container_feedback(&self, tree: &UiTree, surface: NodeId) -> bool {
        self.has_pending_container_query_feedback(tree, surface)
            || self.has_pending_virtual_feedback(tree, surface)
    }

    pub(super) fn install_queries(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let mut queries = Queries::default();
        let mut branch_axes = FxHashMap::<usize, u8>::default();
        for branch in self.bundle.branches.iter() {
            if let Some(parent) = branch.parent {
                let axes = branch.dags(self).fold(0, |axes, dag| {
                    axes | container_axes(&self.bundle.program, dag)
                });
                if axes != 0 {
                    *branch_axes.entry(parent).or_default() |= axes;
                }
            }
        }
        let mut event_axes_by_node = FxHashMap::<usize, u8>::default();
        for site in &self.bundle.lifecycle.events.event_sites {
            let axes = self.event_site_container_axes(site);
            if axes != 0 {
                *event_axes_by_node.entry(site.node).or_default() |= axes;
            }
        }
        for (index, node) in self.bundle.nodes.indexed() {
            let mut hosts = [None; 2];
            let mut declarations = Vec::new();
            let mut exact = branch_axes.remove(&index).unwrap_or_default();
            for (property, prop) in node.props().iter().enumerate() {
                exact |= container_axes(&self.bundle.program, prop.binding.dag);
                let mut tests = SmallVec::<[Test; 2]>::new();
                let mut conjunction = true;
                for guard in &prop.guards {
                    if !style::container_condition(&self.bundle.program, guard.dag) {
                        continue;
                    }
                    let dag = self.bundle.program.dag(guard.dag).ok_or(rom::INVALID)?;
                    let simple = read_tests(&self.bundle.program, dag, &mut tests)?;
                    conjunction &= simple && guard.sense;
                }
                if tests.is_empty() {
                    continue;
                }
                // A nested non-query guard is part of the same flattened condition.
                for guard in &prop.guards {
                    verify_pure(
                        self.bundle.program.dag(guard.dag).ok_or(rom::INVALID)?,
                        self.bundle.program.wide_pseudo(),
                    )?;
                }
                for test in &tests {
                    if hosts[test.axis].is_none() {
                        hosts[test.axis] =
                            Some(self.enclosing_container(index, test.axis, tree, store)?);
                    }
                    if hosts[test.axis] == Some(node.node)
                        && self
                            .bundle
                            .program
                            .string(prop.binding.name)
                            .is_some_and(outer_layout)
                    {
                        return Err(mount_error(
                            "E304",
                            "self queries cannot change the outer box",
                        ));
                    }
                }
                let host = hosts[tests[0].axis];
                let conjunction_host = if conjunction
                    && tests.len() <= 2
                    && tests.iter().all(|test| hosts[test.axis] == host)
                {
                    host
                } else {
                    None
                };
                declarations.push(Declaration {
                    property,
                    tests,
                    conjunction_host,
                    projection: None,
                });
            }
            let event_axes = event_axes_by_node.remove(&index).unwrap_or_default();
            if !declarations.is_empty() || exact != 0 || event_axes != 0 {
                for (axis, host) in hosts.iter_mut().enumerate() {
                    let bit = 1 << axis;
                    if exact & bit != 0 {
                        if host.is_none() {
                            *host = Some(self.enclosing_container(index, axis, tree, store)?);
                        }
                        if let Some(host) = *host {
                            queries
                                .scopes
                                .entry(host)
                                .or_default()
                                .exact_readers
                                .push((index, bit));
                        }
                    } else if event_axes & bit != 0 {
                        *host = host
                            .or_else(|| self.enclosing_container(index, axis, tree, store).ok());
                        if let Some(host) = *host {
                            queries.scopes.entry(host).or_default();
                        }
                    }
                }
                for host in hosts
                    .into_iter()
                    .flatten()
                    .filter(|_| !declarations.is_empty())
                {
                    let scope = queries.scopes.entry(host).or_default();
                    if scope.subscribers.last().is_none_or(|sub| sub.node != index) {
                        scope.subscribers.push(Subscription {
                            node: index,
                            bits: 0,
                        });
                    }
                }
                queries.subscribers.insert(
                    index,
                    Subscriber {
                        hosts,
                        declarations,
                    },
                );
            }
        }
        let prev_queries = &self.bundle.lifecycle.queries;
        queries.layout_revision = prev_queries.layout_revision;
        for (&host, previous) in &prev_queries.scopes {
            if let Some(scope) = queries.scopes.get_mut(&host) {
                scope.definition = previous.definition.clone();
                scope.mask = previous.mask;
                scope.settled = previous.settled;
            } else if previous.definition.is_some() && tree.kind(host).is_some() {
                tree.set_container_query_scope(host, None)
                    .map_err(tree_error)?;
            }
        }
        self.bundle.lifecycle.queries.scopes.clear();
        queries.needs_refresh = !queries.scopes.is_empty();
        for scope in queries.scopes.values_mut() {
            scope.needs_refresh = true;
        }
        queries.staged_extents = std::mem::take(&mut self.bundle.lifecycle.queries.staged_extents);
        self.bundle.lifecycle.queries = queries;
        self.refresh_query_scopes(tree, store, None)
    }

    pub(super) fn refresh_query_scopes(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mut dirty: Option<&mut dirty::Invalidation>,
    ) -> Result<(), BundleError> {
        if !self.bundle.lifecycle.queries.needs_refresh {
            return Ok(());
        }
        let mut scopes = std::mem::take(&mut self.bundle.lifecycle.queries.scopes);
        let mut definition = std::mem::take(&mut self.bundle.lifecycle.queries.definition_scratch);
        let result = (|| {
            for (&host, scope) in scopes.iter_mut().filter(|(_, scope)| scope.needs_refresh) {
                if tree.kind(host).is_none() {
                    continue;
                }
                self.bundle.lifecycle.queries.define_scope(
                    self,
                    tree,
                    store,
                    (host, scope),
                    &mut definition,
                    dirty.as_deref_mut(),
                )?;
                if scope.definition.as_ref() != Some(&definition.scope) {
                    let retained = match &mut scope.definition {
                        Some(previous)
                            if previous.rules == definition.scope.rules
                                && scope
                                    .subscribers
                                    .iter()
                                    .map(|sub| sub.bits)
                                    .eq(definition.subscriptions.iter().copied()) =>
                        {
                            let updated = tree
                                .update_container_query_breakpoints(
                                    host,
                                    &definition.scope.breakpoints,
                                )
                                .map_err(tree_error)?;
                            if updated {
                                previous
                                    .breakpoints
                                    .clone_from(&definition.scope.breakpoints);
                            }
                            updated
                        }
                        _ => false,
                    };
                    if !retained {
                        tree.set_container_query_scope(host, Some(definition.scope.clone()))
                            .map_err(tree_error)?;
                        let previous = scope
                            .definition
                            .get_or_insert_with(ContainerQueryScope::default);
                        previous.rules.clone_from(&definition.scope.rules);
                        previous
                            .breakpoints
                            .clone_from(&definition.scope.breakpoints);
                        scope.mask = None;
                        for subscriber in &scope.subscribers {
                            if let Some(dirty) = dirty.as_deref_mut() {
                                dirty.mark_node(subscriber.node);
                            }
                        }
                    }
                }
                for (subscriber, &bits) in
                    scope.subscribers.iter_mut().zip(&definition.subscriptions)
                {
                    subscriber.bits = bits;
                }
                for &(index, ordinal, projection) in &definition.projections {
                    if let Some(Projection {
                        native_layout: Err(fault),
                        ..
                    }) = projection
                    {
                        self.host
                            .lower_faults
                            .guard(self.bundle.nodes[index].node, fault);
                    }
                    if let Some(declaration) = self
                        .bundle
                        .lifecycle
                        .queries
                        .subscribers
                        .get_mut(&index)
                        .and_then(|subscriber| subscriber.declarations.get_mut(ordinal))
                        && declaration.projection != projection
                    {
                        declaration.projection = projection;
                        if let Some(dirty) = dirty.as_deref_mut() {
                            dirty.mark_node(index);
                        }
                    }
                }
                scope.needs_refresh = false;
            }
            Ok(())
        })();
        self.bundle.lifecycle.queries.scopes = scopes;
        self.bundle.lifecycle.queries.definition_scratch = definition;
        self.bundle.lifecycle.queries.needs_refresh = result.is_err();
        result
    }

    fn enclosing_container(
        &self,
        index: usize,
        axis: usize,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<NodeId, BundleError> {
        self.query_ancestors(index)
            .find(|&index| self.container_axes_at(index, tree, store)[axis])
            .map(|index| self.bundle.nodes[index].node)
            .ok_or_else(missing_scope)
    }

    fn query_ancestors(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(index), move |&index| {
            if self
                .bundle
                .lifecycle
                .structure
                .portal_sites
                .binary_search(&index)
                .is_ok()
            {
                None
            } else {
                self.bundle.nodes[index].parent
            }
        })
    }

    fn container_axes_at(&self, index: usize, tree: &mut UiTree, store: &DataStore) -> [bool; 2] {
        let Some(prop) = self.directive_property(&self.bundle.nodes[index], "@container:axis")
        else {
            return [false; 2];
        };
        self.evaluate_directive(prop, index, tree, store, |value| {
            let both = style::variant(value, "size") || style::variant(value, "both");
            Some(["inline", "block"].map(|axis| both || style::variant(value, axis)))
        })
        .unwrap_or_default()
    }
}

fn missing_scope() -> BundleError {
    mount_error(
        "E306",
        "container predicate has no compatible enclosing scope",
    )
}

fn invalid_comparison() -> BundleError {
    mount_error(
        "E304",
        "container predicate requires a static border-box threshold",
    )
}

fn outer_layout(name: &str) -> bool {
    fret_loader::schema::BuiltinProp::from_name(name)
        .is_some_and(|prop| prop.changes_container_box())
}

fn verify_pure(dag: Dag<'_>, wide: bool) -> Result<(), BundleError> {
    let impure = dag.ops.as_chunks::<8>().0.iter().any(|op| {
        if op[0] != OP_LOAD_PSEUDO_STATE {
            return false;
        }
        let mask = u32::from(operand(op, 0)) | (u32::from(operand(op, 1)) << 16);
        operand(op, 2) != 0 || !fret_loader::PseudoStateMask::allowed_in_container(mask, wide)
    });
    if impure {
        return Err(mount_error(
            "E308",
            "container queries require public, non-interactive guards",
        ));
    }
    Ok(())
}

fn operand(op: &[u8; 8], index: usize) -> u16 {
    let start = 2 + 2 * index;
    u16::from_le_bytes([op[start], op[start + 1]])
}

fn constant_bits(bundle: &FretBundle, dag: Dag<'_>, op: &[u8; 8]) -> Option<u64> {
    let ConstantValue::Bits(bits) = bundle
        .constant(dag.const_base.checked_add(u32::from(operand(op, 0)))?)?
        .value
    else {
        return None;
    };
    Some(bits)
}

fn read_tests(
    bundle: &FretBundle,
    dag: Dag<'_>,
    tests: &mut SmallVec<[Test; 2]>,
) -> Result<bool, BundleError> {
    let ops = dag.ops.as_chunks::<8>().0;
    let mut direct = SmallVec::<[usize; 2]>::new();
    let mut used = [false; fret_loader::MAX_DAG_LEN];
    for (index, op) in ops.iter().enumerate() {
        let opcode = op[0];
        if !matches!(opcode, OP_EQ_NE_CMP | OP_PURE_ARITH) {
            continue;
        }
        let a = usize::from(operand(op, 0));
        let b = usize::from(operand(op, 1));
        let Some((left, right)) = ops.get(a).zip(ops.get(b)) else {
            continue;
        };
        let (axis_reg, threshold_reg, reversed) = match (left[0], right[0]) {
            (OP_LOAD_CONTAINER, _) => (a, b, false),
            (_, OP_LOAD_CONTAINER) => (b, a, true),
            _ => continue,
        };
        let mode = operand(op, 2);
        use ContainerComparison as C;
        let comparison = match (opcode, mode, reversed) {
            (OP_EQ_NE_CMP, 0 | 1, _) => C::Equal,
            (OP_PURE_ARITH, 7, false) | (OP_PURE_ARITH, 9, true) => C::Less,
            (OP_PURE_ARITH, 8, false) | (OP_PURE_ARITH, 10, true) => C::AtMost,
            (OP_PURE_ARITH, 9, false) | (OP_PURE_ARITH, 7, true) => C::Greater,
            (OP_PURE_ARITH, 10, false) | (OP_PURE_ARITH, 8, true) => C::AtLeast,
            _ => continue,
        };
        let threshold_op = &ops[threshold_reg];
        if dag.reg_types.get(threshold_reg) != Some(&TY_LENGTH_ID) {
            return Err(invalid_comparison());
        }
        let threshold = match threshold_op[0] {
            OP_CONST_SCALAR => Threshold::Literal(
                constant_bits(bundle, dag, threshold_op).ok_or_else(invalid_comparison)?,
            ),
            OP_LOAD_TOKEN if operand(threshold_op, 0) >= 2 => Threshold::Token {
                schema: operand(threshold_op, 0),
                slot: operand(threshold_op, 1),
            },
            _ => return Err(invalid_comparison()),
        };
        let axis = usize::from(operand(&ops[axis_reg], 0));
        used[axis_reg] = true;
        tests.push(Test {
            axis,
            comparison,
            threshold,
        });
        if opcode != OP_EQ_NE_CMP || mode == 0 {
            direct.push(index);
        }
    }
    if ops
        .iter()
        .zip(used)
        .any(|(op, used)| op[0] == OP_LOAD_CONTAINER && !used)
    {
        return Err(invalid_comparison());
    }
    // A native core rule can express a comparison or two comparisons joined
    // by a short-circuit AND. Other pure conditions use the normal style VM.
    let [first, tail @ ..] = direct.as_slice() else {
        return Ok(false);
    };
    let last = ops.len() - 1;
    Ok(match tail {
        [] => *first == last,
        [second] => {
            let merge = &ops[last];
            let branch = usize::from(operand(merge, 2));
            let no = usize::from(operand(merge, 1));
            merge[0] == OP_PHI_MERGE
                && usize::from(operand(merge, 0)) == *second
                && ops.get(branch).is_some_and(|op| {
                    op[0] == OP_BRANCH_FALSE && usize::from(operand(op, 0)) == *first
                })
                && dag.reg_types.get(no) == Some(&TY_BOOL_ID)
                && ops.get(no).is_some_and(|op| {
                    op[0] == OP_CONST_SCALAR && constant_bits(bundle, dag, op) == Some(0)
                })
        }
        _ => false,
    })
}

pub(super) fn query_units(
    environment: Option<crate::SurfaceEnvironment>,
) -> (ViewportMetrics, f32) {
    environment.map_or((ViewportMetrics::new([0.0; 2]), 1.0), |env| {
        (env.viewport, env.effective_hud_scale())
    })
}

impl Test {
    fn resolve(
        self,
        input: &style::Inputs<'_>,
        view: ViewportMetrics,
        density: vm::UnitScale,
    ) -> Option<ContainerPredicate> {
        let bits = match self.threshold {
            Threshold::Literal(bits) => bits,
            Threshold::Token { schema, slot } => input.token(schema, slot)?.0.packed()?.bits(),
        };
        let [w, h] = view.size();
        let threshold = match pools::length(bits, density)? {
            Length::Px(n) => n,
            Length::Rem(n) => n * view.root_font_size(),
            Length::Vw(n) => n / 100.0 * w,
            Length::Vh(n) => n / 100.0 * h,
            Length::Vmin(n) => n / 100.0 * w.min(h),
            Length::Vmax(n) => n / 100.0 * w.max(h),
            _ => return None,
        };
        (threshold.is_finite() && threshold >= 0.0).then_some(ContainerPredicate::new(
            [LayoutAxis::X, LayoutAxis::Y][self.axis],
            self.comparison,
            threshold,
        ))
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn hostless_event_subscribers_retire_before_keyed_slots_are_reused() {
    use super::BundleMountOptions;
    use crate::UiValue;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
action measure(Number) = "measure"
export component Main() {
    col &list { for item in items key item {
        row { on click => emit measure(container.w / 1px); text(f"{item}") }
    } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("items");
    let rows = |first| UiValue::from(vec![UiValue::I64(first), UiValue::I64(first + 1)]);
    assert!(store.set(path, rows(1)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[path])
                .with_actions(&["measure"]),
        )
        .unwrap();
    let check_rows = |mount: &MountedBundle, tree: &UiTree| {
        let queries = &mount.bundle.lifecycle.queries;
        let children = tree.children(mount.named_node("list").unwrap());
        assert_eq!(children.len(), 2);
        assert_eq!(queries.subscribers.len(), children.len());
        for &row in children {
            let slot = mount.node_index(row).unwrap();
            assert!(queries.has_subscriber(slot));
            assert_eq!(queries.hosts(slot), [None, None]);
        }
    };
    check_rows(&mount, &tree);
    let peak = mount.bundle.nodes.len();
    for first in [3, 5] {
        assert!(store.set(path, UiValue::empty_list()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.children(mount.named_node("list").unwrap()).is_empty());
        assert!(!mount.bundle.lifecycle.queries.has_subscribers());

        assert!(store.set(path, rows(first)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.bundle.nodes.len(), peak);
        check_rows(&mount, &tree);
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn retired_bundle_releases_query_subscriptions() {
    use fret_core::layout::LayoutPass;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &sample(w: 20px, h: 12px, opacity: container.w / 400px)
        if container.w > 100px { frame &wide(w: 20px, h: 12px) }
    }
}
"#,
    )
    .unwrap()
    .mount("Main", &mut tree, &mut store, Default::default())
    .unwrap();
    let root = mount.root();
    let node = mount.named_node("sample").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([160.0, 180.0])));
    assert!(mount.has_pending_container_feedback(&tree, root));
    assert!(!mount.bundle.lifecycle.queries.scopes.is_empty());
    assert!(!mount.bundle.lifecycle.queries.subscribers.is_empty());
    mount.inspect_style(&mut tree, &store, Some(node)).unwrap();
    assert!(mount.style_trace(&tree, &store, node).is_some());

    assert!(tree.remove_subtree(root));
    assert!(mount.retire_if_root_lost(&mut tree, &mut store).unwrap());
    assert!(mount.bundle.lifecycle.queries.scopes.is_empty());
    assert!(mount.bundle.lifecycle.queries.subscribers.is_empty());
    assert!(mount.bundle.lifecycle.queries.staged_extents.is_empty());
    assert!(!mount.has_pending_container_feedback(&tree, root));
    assert!(mount.bundle.lifecycle.tables.properties.is_empty());
    assert!(mount.bundle.lifecycle.tables.inspected_node.is_none());
}
