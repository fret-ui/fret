//! Links lexical output reads to component slots and controller values.

use rustc_hash::{FxHashMap, FxHashSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, PoisonError},
};

use fret_loader::{
    NULLABLE_TYPE_BIT, OP_LOAD_CONTEXT, OP_LOAD_PARAM, OP_LOAD_STATE, TY_BOOL_ID, TY_INT_ID,
    TY_NUMBER_ID, TY_STRING_ID, type_assignable_to_slot,
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    Binding, BundleError, DataStore, Guard, LiveBinding, MountedBundle, NodeId, ParameterBinding,
    UiTree, UiValue, WriteChannel, events, mount_error, rom, style, vm,
};
use crate::{PathId, schema::OutputOwner, store::MountToken};

type Slot = (usize, u8, u16);
type LexicalDag = (Option<usize>, Option<usize>, u32);
pub(super) type PortSlot = (usize, u16);

fn lexical_read(
    mount: &MountedBundle,
    reads: &BTreeMap<PortSlot, Read>,
    mut key: PortSlot,
) -> Option<PortSlot> {
    loop {
        if reads.contains_key(&key) {
            return Some(key);
        }
        key.0 = mount.bundle.instances.get(key.0)?.lexical_parent?;
    }
}

pub(super) struct Read {
    pub(super) instance: usize,
    pub(super) output: Output,
    pub(super) ty: u16,
    pub(super) guards: SmallVec<[Guard; 2]>,
}

pub(super) struct Port {
    pub(super) slot: u16,
    pub(super) output: Output,
    pub(super) ty: u16,
}

pub(super) enum Output {
    Component(Binding),
    Native(Native),
}

impl Output {
    fn native(&self) -> Option<&Native> {
        match self {
            Self::Component(_) => None,
            Self::Native(native) => Some(native),
        }
    }
}

pub(super) struct Native {
    node: usize,
    name: SmolStr,
    inputs: SmallVec<[(bool, usize); 2]>,
    paths: Option<[PathId; 2]>,
    prior_sample: Option<NativeSample>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct NativeSample {
    value: UiValue,
    observed: Option<UiValue>,
}

pub(crate) type ControllerOutputs = FxHashMap<(u64, SmolStr), NativeSample>;

impl Native {
    pub(super) fn reads<'a>(
        &'a self,
        mount: &'a MountedBundle,
    ) -> impl Iterator<Item = (usize, u32)> + 'a {
        self.inputs.iter().flat_map(move |&(_, index)| {
            let property = &mount.bundle.nodes[self.node].props[index];
            std::iter::once((property.instance, property.binding.dag)).chain(
                property
                    .guards
                    .iter()
                    .map(|guard| (guard.instance, guard.dag)),
            )
        })
    }

    pub(super) fn paths(&self) -> impl Iterator<Item = PathId> {
        self.paths.into_iter().flatten()
    }

    fn sample<'a>(&'a self, store: &'a DataStore) -> Option<(&'a UiValue, Option<&'a UiValue>)> {
        if let Some([value, observed]) = self.paths {
            let read = |path| {
                store
                    .is_initialized(path)
                    .then(|| store.public_value(path))
                    .flatten()
            };
            return Some((read(value)?, read(observed)));
        }
        self.prior_sample
            .as_ref()
            .map(|sample| (&sample.value, sample.observed.as_ref()))
    }

    fn value(
        &self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
        ty: u16,
    ) -> UiValue {
        self.value_with_inputs(
            mount,
            store,
            &mut vm::Scratch::Live(tree),
            ty,
            (mount.host.environment, None),
        )
    }

    fn value_with_inputs(
        &self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut vm::Scratch<'_>,
        ty: u16,
        (environment, values): (Option<crate::SurfaceEnvironment>, Option<&ProbeValues>),
    ) -> UiValue {
        let node = &mount.bundle.nodes[self.node];
        let authored = self.inputs.iter().rev().find_map(|&(live, index)| {
            let property = &node.props[index];
            if !property.guards.iter().all(|guard| {
                if style::container_condition(&mount.bundle.program, guard.dag) {
                    return false;
                }
                let inputs = style::Inputs::app(
                    mount,
                    store,
                    Some(guard.instance),
                    Some(self.node),
                    Some(tree.tree()),
                )
                .with_structure_inputs(environment, values);
                vm::evaluate_in_with(
                    &mount.bundle.program,
                    guard.dag,
                    &inputs,
                    tree,
                    |result, _| result.value().as_bool(),
                )
                .ok()
                .flatten()
                    == Some(guard.sense)
            }) {
                return None;
            }
            let inputs = style::Inputs::app(
                mount,
                store,
                Some(property.instance),
                Some(self.node),
                Some(tree.tree()),
            )
            .with_structure_inputs(environment, values);
            Some((
                live,
                style::owned_in(&mount.bundle.program, property.binding.dag, &inputs, tree),
            ))
        });
        let sample = self.sample(store);
        let value = match &authored {
            Some((true, observed)) => sample.filter(|(_, sampled)| *sampled == observed.as_ref()),
            _ => sample,
        }
        .map(|(value, _)| value.clone())
        .or_else(|| authored.and_then(|(_, value)| value));
        value
            .and_then(|value| mount.native_output_value(ty, &value))
            .unwrap_or(match ty {
                TY_BOOL_ID => UiValue::Bool(false),
                TY_STRING_ID => UiValue::from(""),
                _ => UiValue::Null,
            })
    }
}

pub(super) type ProbeSlot = (Option<usize>, u8, u16);
pub(super) type ProbeValues = FxHashMap<ProbeSlot, UiValue>;

impl super::ScratchBuffer for ProbeValues {
    fn clear_on_return(&mut self) {
        self.clear();
    }
}

impl MountedBundle {
    pub(super) fn lexical_value_frame(
        &self,
        mut frame: usize,
        opcode: u8,
        slot: u16,
    ) -> Option<usize> {
        loop {
            let instance = self.bundle.instances.get(frame)?;
            let declared = match opcode {
                OP_LOAD_STATE => instance.values.contains_key(&slot),
                OP_LOAD_CONTEXT => instance.contexts.contains_key(&slot),
                OP_LOAD_PARAM => {
                    instance.loop_inputs.is_some_and(|inputs| {
                        inputs.item == Some(slot) || inputs.index == Some(slot)
                    }) || instance.parameters.contains_key(&slot)
                        || instance.channels.contains_key(&slot)
                        || instance.actuals.iter().any(|actual| actual.slot == slot)
                        || self.bundle.port_schedule.read(frame, slot).is_some()
                }
                _ => return Some(frame),
            };
            if declared {
                return Some(frame);
            }
            frame = instance.lexical_parent?;
        }
    }

    pub(super) fn channel(&self, index: usize, slot: u16) -> Option<&WriteChannel> {
        std::iter::successors(self.bundle.instances.get(index), |frame| {
            self.bundle.instances.get(frame.lexical_parent?)
        })
        .find_map(|frame| frame.channels.get(&slot))
    }

    pub(super) fn provided(&self, index: usize, slot: u16) -> bool {
        std::iter::successors(self.bundle.instances.get(index), |frame| {
            self.bundle.instances.get(frame.lexical_parent?)
        })
        .any(|frame| frame.provided.contains(&slot))
    }

    pub(super) fn has_slot(&self, index: usize, symbol: u32) -> bool {
        let Some(frame) = self.bundle.instances.get(index) else {
            return false;
        };
        let mut slot_name = if symbol == u32::MAX {
            None
        } else {
            let Some(name) = self.bundle.program.string(symbol) else {
                return false;
            };
            Some(name)
        };
        let mut caller = frame.caller;
        let mut depth = 0usize;
        let program = &self.bundle.program;
        let rom = &self.bundle.rom;
        let instances = &self.bundle.instances;
        loop {
            let Some((caller_instance, call_record)) = caller else {
                return false;
            };
            let Some(frame) = instances.get(caller_instance) else {
                return false;
            };
            let Some(caller_owner) = rom.owners.get(&frame.owner) else {
                return false;
            };
            let Some(body) = caller_owner
                .children(call_record)
                .find_map(|(i, r)| (r.tag == rom::NODE_BODY).then_some(i))
            else {
                return false;
            };
            let is_content =
                |tag| matches!(tag, rom::NODE | rom::IF | rom::MATCH | rom::FOR | rom::SLOT);
            let body_has_content = |body_idx: usize| {
                caller_owner
                    .children(body_idx)
                    .any(|(_, r)| is_content(r.tag))
            };
            let explicit_fill = caller_owner.children(body).find_map(|(i, r)| {
                (r.tag == rom::FILL && program.string(r.symbol) == slot_name).then_some(i)
            });
            let slot_index = if let Some(fill) = explicit_fill {
                let Some(fill_record) = caller_owner.records.get(fill) else {
                    return false;
                };
                let mut children = caller_owner
                    .children(fill)
                    .filter(|(_, r)| r.tag != rom::FILL_ARG)
                    .peekable();
                let Some((first_i, first_r)) = children.next() else {
                    return false;
                };
                let has_more = children.peek().is_some();
                if fill_record.flags & rom::FILL_RELAY == 0 {
                    if !has_more && first_r.tag == rom::BODY {
                        return body_has_content(first_i);
                    }
                    return std::iter::once((first_i, first_r))
                        .chain(children)
                        .any(|(i, r)| {
                            if r.tag == rom::BODY {
                                body_has_content(i)
                            } else {
                                is_content(r.tag)
                            }
                        });
                }
                if !has_more && first_r.tag == rom::BODY {
                    let mut content = caller_owner
                        .children(first_i)
                        .filter(|(_, r)| is_content(r.tag));
                    let Some((si, sr)) = content.next() else {
                        return false;
                    };
                    if sr.tag != rom::SLOT || content.next().is_some() {
                        return true;
                    }
                    si
                } else {
                    let mut content = std::iter::once((first_i, first_r))
                        .chain(children)
                        .filter(|(_, r)| is_content(r.tag));
                    let Some((si, sr)) = content.next() else {
                        return false;
                    };
                    if sr.tag != rom::SLOT || content.next().is_some() {
                        return true;
                    }
                    si
                }
            } else if slot_name.is_some() {
                return false;
            } else {
                let mut content = caller_owner
                    .children(body)
                    .filter(|(_, r)| is_content(r.tag));
                let Some((first_i, first_r)) = content.next() else {
                    return false;
                };
                if content.next().is_some() || first_r.tag != rom::SLOT {
                    return true;
                }
                first_i
            };
            let has_fallback = caller_owner.children(slot_index).any(|(i, r)| {
                if r.tag == rom::SLOT_ARGS {
                    false
                } else if r.tag == rom::BODY {
                    body_has_content(i)
                } else {
                    is_content(r.tag)
                }
            });
            if has_fallback {
                return true;
            }
            depth += 1;
            if depth > 64 {
                return false;
            }
            let Some(slot_record) = caller_owner.records.get(slot_index) else {
                return false;
            };
            slot_name = program.string(slot_record.symbol);
            caller = frame.caller;
        }
    }

    pub(super) fn value_slot(&self, frame: Option<usize>, opcode: u8, slot: u16) -> ProbeSlot {
        (
            frame.and_then(|frame| self.lexical_value_frame(frame, opcode, slot)),
            opcode,
            slot,
        )
    }
}

impl LiveBinding {
    pub(super) fn target(self) -> Option<(u8, u16)> {
        match self {
            Self::Value { binding, .. } => Some((OP_LOAD_STATE, binding.slot?)),
            Self::Context { slot, .. } => Some((OP_LOAD_CONTEXT, slot)),
        }
    }

    pub(super) fn input(self, target: Option<usize>) -> (Option<usize>, Option<usize>, Binding) {
        match self {
            Self::Value {
                binding,
                theme_parent,
            } => (target, theme_parent, binding),
            Self::Context {
                source,
                theme_parent,
                binding,
                ..
            } => (Some(source), theme_parent, binding),
        }
    }
}

#[derive(Default)]
pub(super) struct BranchProbe {
    order: Vec<(ProbeSlot, Value)>,
    values: Mutex<SmallVec<[ProbeValues; 1]>>,
}

impl BranchProbe {
    pub(super) fn new(mount: &MountedBundle, dags: &[(usize, u32)]) -> Result<Self, BundleError> {
        Self::build(mount, dags, false)
    }

    fn build(
        mount: &MountedBundle,
        dags: &[(usize, u32)],
        outputs: bool,
    ) -> Result<Self, BundleError> {
        if dags.is_empty() && !outputs {
            return Ok(Self::default());
        }
        let globals: FxHashMap<_, _> = mount
            .bundle
            .rom
            .globals
            .iter()
            .flat_map(|id| {
                let owner = &mount.bundle.rom.owners[id];
                let declaration = &owner.records[0];
                (declaration.tag == rom::COMPUTED)
                    .then(|| owner.refs(declaration))
                    .into_iter()
                    .flatten()
                    .filter_map(|binding| Some((binding.slot?, binding)))
            })
            .collect();
        enum Step {
            Dag(Option<usize>, u32),
            Load(ProbeSlot),
            Finish(ProbeSlot, Value),
        }
        let mut pending: Vec<_> = dags
            .iter()
            .map(|&(frame, dag)| Step::Dag(Some(frame), dag))
            .collect();
        if outputs {
            pending.extend(
                mount
                    .bundle
                    .port_schedule
                    .reads
                    .keys()
                    .map(|&(frame, slot)| Step::Load((Some(frame), OP_LOAD_PARAM, slot))),
            );
        }
        let mut visiting = FxHashSet::default();
        let mut settled = FxHashSet::default();
        let mut order = Vec::new();
        while let Some(step) = pending.pop() {
            match step {
                Step::Dag(frame, dag) => {
                    let dag = mount.bundle.program.dag(dag).ok_or(rom::INVALID)?;
                    pending.extend(dag.sources().filter_map(|source| {
                        matches!(
                            source.opcode,
                            OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT
                        )
                        .then_some(Step::Load((
                            frame,
                            source.opcode,
                            source.a,
                        )))
                    }));
                }
                Step::Load((frame, opcode, slot)) => {
                    let (frame, opcode, slot) = mount.value_slot(frame, opcode, slot);
                    let read = frame
                        .filter(|_| opcode == OP_LOAD_PARAM)
                        .and_then(|frame| mount.bundle.port_schedule.read(frame, slot));
                    let local = frame.and_then(|frame| {
                        let instance = &mount.bundle.instances[frame];
                        match opcode {
                            OP_LOAD_PARAM if read.is_some() => Some(Value::Output),
                            OP_LOAD_PARAM => instance
                                .actuals
                                .iter()
                                .find(|actual| actual.slot == slot)
                                .copied()
                                .map(Value::Actual),
                            _ => instance
                                .live_bindings
                                .iter()
                                .copied()
                                .find(|binding| binding.target() == Some((opcode, slot)))
                                .map(Value::Live),
                        }
                    });
                    let (frame, value) = if let Some(value) = local {
                        (frame, value)
                    } else if opcode == OP_LOAD_STATE
                        && let Some(&binding) = globals.get(&slot)
                    {
                        (
                            None,
                            Value::Live(LiveBinding::Value {
                                binding,
                                theme_parent: None,
                            }),
                        )
                    } else {
                        continue;
                    };
                    let key = (frame, opcode, slot);
                    if settled.contains(&key) {
                        continue;
                    }
                    if !visiting.insert(key) {
                        return Err(mount_error("E216", "cyclic structural dependency"));
                    }
                    pending.push(Step::Finish(key, value));
                    pending.extend(
                        value
                            .inputs(mount, frame, read)
                            .into_iter()
                            .map(|(frame, _, dag)| Step::Dag(frame, dag)),
                    );
                    pending.extend(
                        Value::output_slot(read)
                            .map(|(frame, opcode, slot)| Step::Load((Some(frame), opcode, slot))),
                    );
                }
                Step::Finish(key, value) => {
                    visiting.remove(&key);
                    settled.insert(key);
                    order.push((key, value));
                }
            }
        }
        let mut values = ProbeValues::default();
        values.reserve(order.len());
        let values = Mutex::new(smallvec::smallvec![values]);
        if !order.is_empty() {
            drop(values.lock().unwrap_or_else(PoisonError::into_inner));
        }
        Ok(Self { order, values })
    }

    pub(super) fn matches(
        &self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        self.with_values(
            mount,
            store,
            &mut vm::Scratch::Live(tree),
            environment,
            |tree, values| {
                let Some(tree) = tree.live() else {
                    return false;
                };
                mount.bundle.branches.iter().all(|branch| {
                    branch
                        .resolve(mount, store, tree, environment, values)
                        .is_ok_and(|selected| selected == branch.selected)
                })
            },
        )
    }

    pub(super) fn with_values<R>(
        &self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut vm::Scratch<'_>,
        environment: Option<crate::SurfaceEnvironment>,
        inspect: impl FnOnce(&mut vm::Scratch<'_>, Option<&ProbeValues>) -> R,
    ) -> R {
        if self.order.is_empty() {
            return inspect(tree, None);
        }
        let mut scratch = super::LocalScratch::checkout(&self.values);
        let values = &mut scratch.value;
        for &(key @ (frame, _, slot), value) in &self.order {
            let scope = |frame: Option<usize>| {
                frame.and_then(|index| mount.bundle.instances[index].theme_parent)
            };
            let evaluate = |tree: &mut vm::Scratch<'_>, frame, scope, dag| {
                let input = style::Inputs::app(mount, store, frame, scope, Some(tree.tree()))
                    .with_structure_inputs(environment, Some(values));
                style::owned_in(&mount.bundle.program, dag, &input, tree)
            };
            let next = match value {
                Value::Live(live) => {
                    let (source, theme_parent, binding) = live.input(frame);
                    evaluate(tree, source, theme_parent, binding.dag)
                }
                Value::Actual(actual) => evaluate(
                    tree,
                    Some(actual.source),
                    actual.theme_parent,
                    actual.binding.dag,
                ),
                Value::Output => frame.and_then(|frame| {
                    let read = mount.bundle.port_schedule.read(frame, slot)?;
                    if read.ty & NULLABLE_TYPE_BIT != 0
                        && !read.guards.iter().all(|guard| {
                            evaluate(
                                tree,
                                Some(guard.instance),
                                scope(Some(guard.instance)),
                                guard.dag,
                            )
                            .and_then(|value| value.as_bool())
                                == Some(guard.sense)
                        })
                    {
                        return None;
                    }
                    match &read.output {
                        Output::Component(binding) => values
                            .get(&(Some(read.instance), OP_LOAD_STATE, binding.slot?))
                            .cloned(),
                        Output::Native(native) => Some(native.value_with_inputs(
                            mount,
                            store,
                            tree,
                            read.ty,
                            (environment, Some(values)),
                        )),
                    }
                }),
            };
            values.insert(key, next.unwrap_or_default());
        }
        inspect(tree, Some(values))
    }
}

#[derive(Clone, Copy)]
enum Value {
    Live(LiveBinding),
    Actual(ParameterBinding),
    Output,
}

#[derive(Clone, Copy)]
pub(super) struct ValueStep {
    pub(super) target: ProbeSlot,
    value: Value,
}

impl ValueStep {
    // An unlinked row reserves its value ordinal, but no frame or node.
    pub(super) const VACANT: Self = Self {
        target: (None, OP_LOAD_PARAM, 0),
        value: Value::Output,
    };

    pub(super) fn argument(frame: usize, actual: ParameterBinding) -> Self {
        Self {
            target: (Some(frame), OP_LOAD_PARAM, actual.slot),
            value: Value::Actual(actual),
        }
    }

    pub(super) fn inputs(
        self,
        mount: &MountedBundle,
    ) -> impl Iterator<Item = (Option<usize>, Option<usize>, u32)> {
        // The invalidation linker walks prefix dependencies from each root.
        // A prefix cannot be independently evaluated without its earlier slots.
        let inputs = if let Value::Live(live) = self.value {
            let (source, theme_parent, binding) = live.input(self.target.0);
            smallvec::smallvec![(source, theme_parent, binding.dag)]
        } else {
            self.value.inputs(mount, self.target.0, self.read(mount))
        };
        inputs.into_iter()
    }

    fn read(self, mount: &MountedBundle) -> Option<&Read> {
        (matches!(self.value, Value::Output))
            .then(|| {
                mount
                    .bundle
                    .port_schedule
                    .read(self.target.0?, self.target.2)
            })
            .flatten()
    }

    pub(super) fn output_slot(self, mount: &MountedBundle) -> Option<ProbeSlot> {
        let (frame, opcode, slot) = Value::output_slot(self.read(mount))?;
        Some((Some(frame), opcode, slot))
    }

    pub(super) fn native_paths(self, mount: &MountedBundle) -> impl Iterator<Item = PathId> {
        self.read(mount)
            .and_then(|read| read.output.native())
            .into_iter()
            .flat_map(Native::paths)
    }

    pub(super) fn refresh(
        self,
        mount: &mut MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
    ) -> bool {
        let (frame, _, slot) = self.target;
        match (frame, self.value) {
            (Some(frame), Value::Live(binding)) => mount.evaluate_live(frame, binding, store, tree),
            (Some(frame), value) => {
                let next = mount.linked_parameter(value, self.read(mount), store, tree);
                replace_sample(&mut mount.bundle.instances[frame].parameters, slot, next)
            }
            (None, Value::Live(LiveBinding::Value { binding, .. })) => {
                let changed = mount.global_sample(slot, binding.dag, tree, store);
                if changed {
                    mount.scratch.computed_readbacks_dirty.push(slot);
                }
                changed
            }
            _ => false,
        }
    }
}

pub(super) fn replace_sample(
    samples: &mut rustc_hash::FxHashMap<u16, UiValue>,
    slot: u16,
    next: UiValue,
) -> bool {
    use std::collections::hash_map::Entry;
    match samples.entry(slot) {
        Entry::Occupied(mut entry) => {
            if entry.get() == &next {
                return false;
            }
            entry.insert(next);
        }
        Entry::Vacant(entry) => {
            entry.insert(next);
        }
    }
    true
}

impl Value {
    fn inputs(
        self,
        mount: &MountedBundle,
        frame: Option<usize>,
        read: Option<&Read>,
    ) -> SmallVec<[LexicalDag; 4]> {
        let mut dags = SmallVec::new();
        match self {
            Self::Live(live) => {
                let (source, theme_parent, binding) = live.input(frame);
                dags.push((source, theme_parent, binding.dag));
                dags.extend(
                    mount
                        .bundle
                        .rom
                        .split_lets(&mount.bundle.program, binding.dag)
                        .iter()
                        .map(|chunk| (source, theme_parent, chunk.dag)),
                );
            }
            Self::Actual(actual) => {
                dags.push((Some(actual.source), actual.theme_parent, actual.binding.dag));
            }
            Self::Output => {
                if let Some(read) = read {
                    if read.ty & NULLABLE_TYPE_BIT != 0 {
                        dags.extend(read.guards.iter().map(|guard| {
                            (
                                Some(guard.instance),
                                mount.bundle.instances[guard.instance].theme_parent,
                                guard.dag,
                            )
                        }));
                    }
                    if let Output::Native(output) = &read.output {
                        dags.extend(
                            output
                                .reads(mount)
                                .map(|(frame, dag)| (Some(frame), Some(output.node), dag)),
                        );
                    }
                }
            }
        }
        dags
    }

    fn output_slot(read: Option<&Read>) -> Option<Slot> {
        let read = read?;
        match &read.output {
            Output::Component(binding) => Some((read.instance, OP_LOAD_STATE, binding.slot?)),
            Output::Native(_) => None,
        }
    }
}

struct OutputProbe {
    probe: BranchProbe,
    // A chain of direct loads can only change through its source paths.
    // Other expressions must be sampled in the current host environment.
    paths: Option<FxHashSet<PathId>>,
}

impl OutputProbe {
    fn direct_paths(probe: &BranchProbe, mount: &MountedBundle) -> Option<FxHashSet<PathId>> {
        let mut paths = FxHashSet::default();
        let mut linked = FxHashSet::default();
        for &(target, value) in &probe.order {
            let step = ValueStep { target, value };
            if matches!(value, Value::Output) {
                if !linked.contains(&step.output_slot(mount)?)
                    || !step.read(mount)?.guards.is_empty()
                {
                    return None;
                }
            } else {
                for (frame, _, dag) in step.inputs(mount) {
                    let dag = mount.bundle.program.dag(dag)?;
                    if dag.ops.len() != 8 {
                        return None;
                    }
                    let source = dag.sources().next()?;
                    if source.opcode == fret_loader::OP_LOAD_EXTERN {
                        paths.insert(mount.bundle.bus.externs.get(&source.a)?.path);
                    } else if !linked.contains(&mount.value_slot(frame, source.opcode, source.a)) {
                        return None;
                    }
                }
            }
            linked.insert(target);
        }
        Some(paths)
    }
}

#[derive(Default)]
pub(super) struct Schedule {
    reads: BTreeMap<PortSlot, Read>,
    ordered: Vec<(Slot, Value)>,
    affected: FxHashSet<Slot>,
    native: FxHashMap<(u64, SmolStr), PortSlot>,
    structural_native: BTreeSet<PortSlot>,
    output_probe: Option<Box<OutputProbe>>,
}

pub(super) fn decode(
    mount: &MountedBundle,
    callee: u16,
    ports: &[u32],
) -> Result<SmallVec<[Port; 4]>, BundleError> {
    let (ports, tail) = ports.as_chunks::<3>();
    if !tail.is_empty() {
        return Err(rom::INVALID.into());
    }
    let owner = mount.bundle.rom.owners.get(&callee).ok_or(rom::INVALID)?;
    ports
        .iter()
        .map(|&[name, slot, ty]| {
            let name = mount.bundle.program.string(name).ok_or(rom::INVALID)?;
            let binding = owner
                .children(0)
                .filter(|(_, record)| record.tag == rom::COMPONENT_BODY)
                .flat_map(|(index, _)| owner.children(index))
                .filter(|(_, record)| record.tag == rom::OUT)
                .flat_map(|(_, record)| owner.refs(record))
                .find(|binding| {
                    binding.slot.is_some()
                        && mount.bundle.program.string(binding.name) == Some(name)
                })
                .ok_or(rom::INVALID)?;
            let slot = u16::try_from(slot).map_err(|_| rom::INVALID)?;
            let ty = u16::try_from(ty).map_err(|_| rom::INVALID)?;
            let result = mount
                .bundle
                .program
                .dag(binding.dag)
                .ok_or(rom::INVALID)?
                .result_ty;
            if !type_assignable_to_slot(result, ty) {
                return Err(rom::INVALID.into());
            }
            Ok(Port {
                slot,
                ty,
                output: Output::Component(binding),
            })
        })
        .collect()
}

fn validate_native_output(
    mount: &MountedBundle,
    tag: &str,
    name: &str,
    ty: u16,
) -> Result<(), BundleError> {
    let output = crate::schema::value_output(tag, name, &mount.bundle.tags)
        .filter(|output| output.owner == OutputOwner::Controller && output.source == "root")
        .ok_or(rom::INVALID)?;
    let (kind, is_nullable) = output
        .kind
        .strip_suffix('?')
        .map_or((output.kind.as_str(), false), |base| (base, true));
    let base = match kind {
        "Bool" => TY_BOOL_ID,
        "Int" => TY_INT_ID,
        "Number" => TY_NUMBER_ID,
        "String" => TY_STRING_ID,
        "List<String>"
            if mount.bundle.program.nominal_kind(ty)
                == Some(fret_loader::NominalTypeKind::List)
                && mount.bundle.program.child_type(ty, 0) == Some(TY_STRING_ID) =>
        {
            ty & !NULLABLE_TYPE_BIT
        }
        "List<String?>"
            if mount.bundle.program.nominal_kind(ty)
                == Some(fret_loader::NominalTypeKind::List)
                && mount.bundle.program.child_type(ty, 0)
                    == Some(TY_STRING_ID | NULLABLE_TYPE_BIT) =>
        {
            ty & !NULLABLE_TYPE_BIT
        }
        "Value"
            if matches!(
                ty & !NULLABLE_TYPE_BIT,
                TY_BOOL_ID | TY_INT_ID | TY_NUMBER_ID | TY_STRING_ID
            ) =>
        {
            ty & !NULLABLE_TYPE_BIT
        }
        _ => return Err(rom::INVALID.into()),
    };
    if ty & !NULLABLE_TYPE_BIT != base || is_nullable && ty & NULLABLE_TYPE_BIT == 0 {
        return Err(rom::INVALID.into());
    }
    Ok(())
}

pub(super) fn link_native(
    mount: &mut MountedBundle,
    store: &DataStore,
    tree: &mut UiTree,
    node: usize,
    payload: &[u32],
    prior: Option<&super::reload::PriorState<'_>>,
    reads: &mut BTreeMap<PortSlot, Read>,
) -> Result<(), BundleError> {
    if payload.is_empty() {
        return Ok(());
    }
    let (ports, tail) = payload.as_chunks::<3>();
    if !tail.is_empty() || mount.bundle.nodes[node].secret {
        return Err(rom::INVALID.into());
    }
    let owner = mount.bundle.nodes[node].instance;
    for &[name, slot, ty] in ports {
        let retained = &mount.bundle.nodes[node];
        let name = mount.bundle.program.string(name).ok_or(rom::INVALID)?;
        let slot = u16::try_from(slot).map_err(|_| rom::INVALID)?;
        let ty = u16::try_from(ty).map_err(|_| rom::INVALID)?;
        // A type ID is local to one verified image. Reuse admission only within
        // that image and registration set, never the live value or its writer.
        let signature = (retained.tag.clone(), SmolStr::new(name), ty);
        if !mount.bundle.admitted_outputs.contains(&signature) {
            validate_native_output(mount, &retained.tag, name, ty)?;
            std::sync::Arc::make_mut(&mut mount.bundle.admitted_outputs).insert(signature);
        }
        let default = retained
            .tag_spec(mount)
            .and_then(|spec| spec.ports().iter().find(|port| port.name == name))
            .and_then(|port| port.default_prop);
        let mut inputs = SmallVec::new();
        for (live, property_name) in default
            .into_iter()
            .map(|name| (false, name))
            .chain([(true, name)])
        {
            for (index, _property) in retained.props.iter().enumerate().filter(|(_, property)| {
                property.directive.is_none()
                    && mount
                        .bundle
                        .program
                        .string(property.binding.name)
                        .is_some_and(|name| {
                            style::property_matches(&retained.tag, name, property_name)
                        })
            }) {
                inputs.push((live, index));
            }
        }
        let name = SmolStr::new(name);
        let prior_sample = prior.and_then(|prior| {
            let previous_site = prior.native_site(retained)?;
            prior
                .mount()
                .bundle
                .port_schedule
                .native
                .get(&(previous_site, name.clone()))
                .and_then(|slot| prior.mount().bundle.port_schedule.reads.get(slot))
                .filter(|read| read.ty == ty)
                .and_then(|read| {
                    let (value, observed) = read.output.native()?.sample(store)?;
                    Some(NativeSample {
                        value: value.clone(),
                        observed: observed.cloned(),
                    })
                })
                .or_else(|| {
                    let previous = prior.node(retained)?;
                    let value = prior.retained_output?(previous, &name)?;
                    let observed = prior
                        .mount()
                        .active_property(store, previous, &name)
                        .cloned();
                    Some(NativeSample { value, observed })
                })
        });
        let prior_sample = prior
            .and_then(|prior| {
                prior
                    .controller_outputs?
                    .get(&(retained.identity.reload, name.clone()))
            })
            .cloned()
            .or(prior_sample);
        let output = Native {
            node,
            name,
            inputs,
            paths: None,
            prior_sample,
        };
        let value = output.value(mount, store, tree, ty);
        let read = Read {
            instance: owner,
            output: Output::Native(output),
            ty,
            guards: retained.gates.clone(),
        };
        if reads.insert((owner, slot), read).is_some() {
            return Err(rom::INVALID.into());
        }
        mount.bundle.instances[owner].parameters.insert(slot, value);
    }
    Ok(())
}

/// Refreshes the lexical inputs of one structural expression during instantiation.
pub(super) fn refresh_cold_dag(
    mount: &mut MountedBundle,
    store: &DataStore,
    tree: &mut UiTree,
    reads: &BTreeMap<PortSlot, Read>,
    instance: usize,
    dag: u32,
) -> Result<(), BundleError> {
    if reads.is_empty() {
        return Ok(());
    }
    enum Step {
        Dag(usize, u32),
        Load(Slot),
        Evaluate(Slot, Value),
    }
    let mut seen = BTreeMap::new();
    let mut pending = SmallVec::<[_; 16]>::new();
    pending.push(Step::Dag(instance, dag));
    while let Some(step) = pending.pop() {
        match step {
            Step::Dag(instance, dag) => {
                let expression = mount.bundle.program.dag(dag).ok_or(rom::INVALID)?;
                pending.extend(
                    expression
                        .sources()
                        .map(|source| Step::Load((instance, source.opcode, source.a))),
                );
            }
            Step::Load((instance, opcode, id)) => {
                let outer = (opcode == OP_LOAD_PARAM)
                    .then(|| lexical_read(mount, reads, (instance, id)))
                    .flatten();
                let Some(instance) = outer
                    .map(|(frame, _)| frame)
                    .or_else(|| mount.lexical_value_frame(instance, opcode, id))
                else {
                    continue;
                };
                let slot = (instance, opcode, id);
                let frame = &mount.bundle.instances[instance];
                let read = outer.and_then(|key| reads.get(&key));
                let value = match opcode {
                    OP_LOAD_PARAM if read.is_some() => Some(Value::Output),
                    OP_LOAD_PARAM => frame
                        .actuals
                        .iter()
                        .find(|actual| actual.slot == id)
                        .copied()
                        .map(Value::Actual),
                    OP_LOAD_STATE | OP_LOAD_CONTEXT => frame
                        .live_bindings
                        .iter()
                        .copied()
                        .find(|binding| binding.target() == Some((opcode, id)))
                        .map(Value::Live),
                    _ => None,
                };
                let Some(value) = value else {
                    continue;
                };
                match seen.get(&slot) {
                    Some(true) => continue,
                    Some(false) => {
                        return Err(mount_error("E216", "cyclic component output dependency"));
                    }
                    None => {
                        seen.insert(slot, false);
                    }
                }
                pending.push(Step::Evaluate(slot, value));
                pending.extend(
                    value
                        .inputs(mount, Some(instance), read)
                        .into_iter()
                        .filter_map(|(instance, _, dag)| Some(Step::Dag(instance?, dag))),
                );
                pending.extend(Value::output_slot(read).map(Step::Load));
            }
            Step::Evaluate(slot @ (instance, _, id), value) => {
                if let Value::Live(binding) = value {
                    mount.evaluate_live(instance, binding, store, tree);
                } else {
                    let read = reads.get(&(instance, id));
                    let value = mount.linked_parameter(value, read, store, tree);
                    mount.bundle.instances[instance]
                        .parameters
                        .insert(id, value);
                }
                seen.insert(slot, true);
            }
        }
    }
    Ok(())
}

impl Schedule {
    pub(super) fn read(&self, instance: usize, slot: u16) -> Option<&Read> {
        self.reads.get(&(instance, slot))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.reads.is_empty()
    }

    pub(super) fn native_prior_sample(&self, key: &(u64, SmolStr)) -> Option<&NativeSample> {
        let slot = self.native.get(key)?;
        self.reads.get(slot)?.output.native()?.prior_sample.as_ref()
    }

    pub(super) fn controller_outputs_changed(&self, samples: &ControllerOutputs) -> bool {
        samples
            .iter()
            .any(|(key, sample)| self.native_prior_sample(key) != Some(sample))
    }

    pub(super) fn has_native_outputs(&self) -> bool {
        !self.native.is_empty()
    }

    pub(super) fn remove_vacant_arguments(&mut self, instances: &super::Slots<super::Instance>) {
        self.ordered
            .retain(|&((frame, _, _), _)| instances.get(frame).is_some());
    }

    pub(super) fn append_argument(&mut self, frame: usize, actual: ParameterBinding) {
        if !self.is_empty() {
            self.ordered
                .push(((frame, OP_LOAD_PARAM, actual.slot), Value::Actual(actual)));
        }
    }

    pub(super) fn native_paths(&self) -> impl Iterator<Item = PathId> + '_ {
        self.native
            .values()
            .filter_map(|slot| self.reads.get(slot)?.output.native())
            .flat_map(Native::paths)
    }

    // A newly expanded branch can read a port that no current branch reads.
    // Probe its transitive producers, including live arguments and native samples,
    // without publishing speculative values into the surviving instances.
    pub(super) fn outputs_changed(
        &self,
        mount: &MountedBundle,
        store: &DataStore,
        tree: &mut UiTree,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> bool {
        let Some(OutputProbe { probe, paths }) = self.output_probe.as_deref() else {
            return !self.is_empty();
        };
        if let Some(paths) = paths
            && let Some(dirty) = &mount.bundle.lifecycle.invalidation
            && !dirty.pending_value_paths(store, paths)
        {
            return false;
        }
        probe.with_values(
            mount,
            store,
            &mut vm::Scratch::Live(tree),
            environment,
            |_, values| {
                self.reads.keys().any(|&(frame, slot)| {
                    values.and_then(|values| values.get(&(Some(frame), OP_LOAD_PARAM, slot)))
                        != mount.bundle.instances[frame].parameters.get(&slot)
                })
            },
        )
    }

    pub(super) fn intersects(
        &self,
        node: impl Fn(usize) -> bool,
        frame: impl Fn(usize) -> bool,
    ) -> bool {
        self.reads.iter().any(|(&(reader, _), read)| {
            frame(reader)
                || frame(read.instance)
                || read.guards.iter().any(|guard| frame(guard.instance))
                || read.output.native().is_some_and(|native| node(native.node))
        })
    }

    pub(super) fn has_native_output_in(&self, nodes: std::ops::Range<usize>) -> bool {
        self.reads.values().any(|read| {
            read.output
                .native()
                .is_some_and(|native| nodes.contains(&native.node))
        })
    }

    pub(super) fn touches_frame(&self, frame: usize) -> bool {
        self.reads
            .iter()
            .any(|(&(reader, _), read)| reader == frame || read.instance == frame)
    }

    pub(super) fn dag_reads_port(&self, mount: &MountedBundle, instance: usize, dag: u32) -> bool {
        if self.affected.is_empty() {
            return false;
        }
        let check = |dag_id: u32| {
            mount.bundle.program.dag(dag_id).is_some_and(|dag| {
                dag.sources().any(|source| {
                    let outer = (source.opcode == OP_LOAD_PARAM)
                        .then(|| lexical_read(mount, &self.reads, (instance, source.a)))
                        .flatten();
                    let Some(origin) = outer
                        .map(|(frame, _)| frame)
                        .or_else(|| mount.lexical_value_frame(instance, source.opcode, source.a))
                    else {
                        return false;
                    };
                    self.affected.contains(&(origin, source.opcode, source.a))
                })
            })
        };
        check(dag)
            || mount
                .bundle
                .rom
                .split_lets(&mount.bundle.program, dag)
                .iter()
                .any(|chunk| check(chunk.dag))
    }

    pub(super) fn watch_native(&mut self, slots: impl IntoIterator<Item = PortSlot>) {
        self.structural_native.extend(slots);
    }

    pub(super) fn structural_native_paths(&self) -> impl Iterator<Item = PathId> + '_ {
        self.structural_native
            .iter()
            .filter_map(|slot| self.reads.get(slot)?.output.native())
            .flat_map(Native::paths)
    }

    pub(super) fn build(
        mount: &MountedBundle,
        reads: BTreeMap<(usize, u16), Read>,
    ) -> Result<Self, BundleError> {
        if reads.is_empty() {
            return Ok(Self::default());
        }
        let total = reads.len()
            + mount
                .bundle
                .instances
                .iter()
                .map(|instance| instance.actuals.len() + instance.live_bindings.len())
                .sum::<usize>();
        let mut entries: Vec<(Slot, Value)> = Vec::with_capacity(total);
        let mut index_of: FxHashMap<Slot, usize> =
            FxHashMap::with_capacity_and_hasher(total, Default::default());
        for (index, instance) in mount.bundle.instances.indexed() {
            for &actual in &instance.actuals {
                let slot = (index, OP_LOAD_PARAM, actual.slot);
                let pos = entries.len();
                if let Some(prev) = index_of.insert(slot, pos) {
                    entries[prev].1 = Value::Actual(actual);
                    index_of.insert(slot, prev);
                } else {
                    entries.push((slot, Value::Actual(actual)));
                }
            }
            for &binding in &instance.live_bindings {
                if let Some((opcode, id)) = binding.target() {
                    let slot = (index, opcode, id);
                    let pos = entries.len();
                    if let Some(prev) = index_of.insert(slot, pos) {
                        entries[prev].1 = Value::Live(binding);
                        index_of.insert(slot, prev);
                    } else {
                        entries.push((slot, Value::Live(binding)));
                    }
                }
            }
        }
        let mut schedule = Self {
            reads,
            ..Self::default()
        };
        let mut output_indices: SmallVec<[usize; 16]> =
            SmallVec::with_capacity(schedule.reads.len());
        for &(index, id) in schedule.reads.keys() {
            let slot = (index, OP_LOAD_PARAM, id);
            let pos = entries.len();
            if index_of.insert(slot, pos).is_some() {
                return Err(rom::INVALID.into());
            }
            entries.push((slot, Value::Output));
            output_indices.push(pos);
        }
        let count = entries.len();
        let mut reverse: Vec<SmallVec<[usize; 2]>> = vec![SmallVec::new(); count];
        let mut indegree: Vec<usize> = vec![0; count];
        let mut ready: Vec<usize> = Vec::with_capacity(count);
        let mut dependencies: SmallVec<[usize; 8]> = SmallVec::new();
        for (pos, &(slot, value)) in entries.iter().enumerate() {
            let (index, opcode, id) = slot;
            let read = (opcode == OP_LOAD_PARAM)
                .then(|| schedule.read(index, id))
                .flatten();
            dependencies.clear();
            for (instance, _, dag) in value.inputs(mount, Some(index), read) {
                for source in mount.bundle.program.dag(dag).ok_or(rom::INVALID)?.sources() {
                    let Some(instance) = instance else { continue };
                    // An outer output has one publisher. Only an actual DAG read
                    // adds an edge to that publisher's slot.
                    let outer = (source.opcode == OP_LOAD_PARAM)
                        .then(|| lexical_read(mount, &schedule.reads, (instance, source.a)))
                        .flatten();
                    if let Some(read) = outer.and_then(|key| schedule.reads.get(&key))
                        && read.ty != source.ty
                    {
                        return Err(rom::INVALID.into());
                    }
                    let Some(origin) = outer
                        .map(|(frame, _)| frame)
                        .or_else(|| mount.lexical_value_frame(instance, source.opcode, source.a))
                    else {
                        continue;
                    };
                    let input = (origin, source.opcode, source.a);
                    if let Some(&dep) = index_of.get(&input) {
                        dependencies.push(dep);
                    }
                }
            }
            if let Some(output_slot) = Value::output_slot(read)
                && let Some(&dep) = index_of.get(&output_slot)
            {
                dependencies.push(dep);
            }
            dependencies.sort_unstable();
            dependencies.dedup();
            if dependencies.is_empty() {
                ready.push(pos);
            } else {
                indegree[pos] = dependencies.len();
                for &dep in &dependencies {
                    reverse[dep].push(pos);
                }
            }
        }
        let mut ordered = Vec::with_capacity(count);
        while let Some(pos) = ready.pop() {
            ordered.push(entries[pos]);
            for &dependent in &reverse[pos] {
                indegree[dependent] -= 1;
                if indegree[dependent] == 0 {
                    ready.push(dependent);
                }
            }
        }
        if ordered.len() != count {
            return Err(mount_error("E216", "cyclic component output dependency"));
        }
        let mut affected = FxHashSet::default();
        let mut queue: SmallVec<[usize; 16]> = output_indices;
        while let Some(pos) = queue.pop() {
            if affected.insert(entries[pos].0) {
                queue.extend(reverse[pos].iter().copied());
            }
        }
        for (&slot, read) in &schedule.reads {
            if let Output::Native(output) = &read.output
                && schedule
                    .native
                    .insert(
                        (
                            mount.bundle.nodes[output.node].identity.reload,
                            output.name.clone(),
                        ),
                        slot,
                    )
                    .is_some()
            {
                return Err(rom::INVALID.into());
            }
        }
        schedule.ordered = ordered;
        schedule.affected = affected;
        Ok(schedule)
    }
}

impl MountedBundle {
    // The ordered DAG includes ordinary component arguments even when they
    // have no port edges. Regenerate those steps from the joined instance image.
    pub(super) fn relink_ports(
        &mut self,
        node: impl Fn(usize) -> usize,
        frame: impl Fn(usize) -> usize,
    ) -> Result<(), BundleError> {
        if self.bundle.port_schedule.is_empty() {
            return Ok(());
        }
        let old = std::mem::take(&mut self.bundle.port_schedule);
        let reads = old
            .reads
            .into_iter()
            .map(|((reader, slot), mut read)| {
                read.instance = frame(read.instance);
                for guard in &mut read.guards {
                    guard.instance = frame(guard.instance);
                }
                if let Output::Native(native) = &mut read.output {
                    native.node = node(native.node);
                }
                ((frame(reader), slot), read)
            })
            .collect();
        self.bundle.port_schedule = Schedule::build(self, reads)?;
        Ok(())
    }

    pub(super) fn link_output_probe(&mut self) -> Result<(), BundleError> {
        if !self.bundle.port_schedule.is_empty() && self.supports_scoped_structure() {
            let probe = BranchProbe::build(self, &[], true)?;
            let paths = OutputProbe::direct_paths(&probe, self);
            self.bundle.port_schedule.output_probe = Some(Box::new(OutputProbe { probe, paths }));
        }
        Ok(())
    }

    pub(super) fn value_steps(&self) -> Vec<ValueStep> {
        let mut steps: Vec<_> = self
            .bundle
            .rom
            .globals
            .iter()
            .flat_map(|id| {
                let owner = &self.bundle.rom.owners[id];
                let declaration = &owner.records[0];
                owner.refs(declaration).filter_map(move |binding| {
                    (declaration.tag == rom::COMPUTED).then_some(ValueStep {
                        target: (None, OP_LOAD_STATE, binding.slot?),
                        value: Value::Live(LiveBinding::Value {
                            binding,
                            theme_parent: None,
                        }),
                    })
                })
            })
            .collect();
        if self.bundle.port_schedule.is_empty() {
            for (frame, instance) in self.bundle.instances.indexed() {
                steps.extend(
                    instance
                        .actuals
                        .iter()
                        .map(|&actual| ValueStep::argument(frame, actual)),
                );
                steps.extend(instance.live_bindings.iter().filter_map(|&binding| {
                    let (opcode, slot) = binding.target()?;
                    Some(ValueStep {
                        target: (Some(frame), opcode, slot),
                        value: Value::Live(binding),
                    })
                }));
            }
        } else {
            steps.extend(self.bundle.port_schedule.ordered.iter().map(
                |&((frame, opcode, slot), value)| ValueStep {
                    target: (Some(frame), opcode, slot),
                    value,
                },
            ));
        }
        steps
    }

    pub(super) fn absent_output(&self, instance: usize, slot: u16) -> Option<&UiValue> {
        static ABSENT: UiValue = UiValue::Null;
        let owner = self
            .bundle
            .rom
            .owners
            .get(&self.bundle.instances.get(instance)?.owner)?;
        let port = owner.outputs.get(&slot)?;
        (port.ty & NULLABLE_TYPE_BIT != 0).then_some(&ABSENT)
    }

    fn native_output_value(&self, ty: u16, value: &UiValue) -> Option<UiValue> {
        let value = match ty & !NULLABLE_TYPE_BIT {
            TY_NUMBER_ID if *value != UiValue::Null => UiValue::F64(value.as_f64()?),
            TY_INT_ID if *value != UiValue::Null => UiValue::I64(value.as_i64()?),
            _ => value.clone(),
        };
        vm::accepts_ui(
            &self.bundle.program,
            &events::RecordFields(&self.bundle.record_fields),
            ty,
            &value,
        )
        .then_some(value)
    }

    pub(super) fn bind_native_outputs(&mut self, store: &mut DataStore, token: MountToken) {
        for read in self.bundle.port_schedule.reads.values_mut() {
            if let Output::Native(native) = &mut read.output {
                let sample = native.prior_sample.take();
                let (value, observed) =
                    sample.map_or((None, None), |sample| (Some(sample.value), sample.observed));
                let [value, observed] =
                    [value, observed].map(|value| store.allocate_bundle_sample_slot(token, value));
                native.paths = value
                    .zip(observed)
                    .map(|(value, observed)| [value, observed]);
            }
        }
    }

    fn native_output(&self, node: NodeId, name: &str) -> Option<(&Native, u16)> {
        let retained = &self.bundle.nodes[self.live_node_index(node)?];
        let slot = self
            .bundle
            .port_schedule
            .native
            .get(&(retained.identity.reload, name.into()))?;
        let read = self.bundle.port_schedule.reads.get(slot)?;
        Some((read.output.native()?, read.ty))
    }

    pub(crate) fn controller_outputs_changed(&self, samples: &ControllerOutputs) -> bool {
        self.bundle
            .port_schedule
            .controller_outputs_changed(samples)
    }

    /// Reports whether a live node has a lexical subscriber to this controller output.
    pub fn has_controller_output(&self, node: NodeId, name: &str) -> bool {
        self.native_output(node, name).is_some()
    }

    pub(crate) fn stage_controller_output(
        &self,
        outputs: &mut ControllerOutputs,
        store: &DataStore,
        node: NodeId,
        name: SmolStr,
        value: &UiValue,
    ) {
        if let Some(index) = self.live_node_index(node)
            && let Some((_, ty)) = self.native_output(node, &name)
            && let Some(value) = self.native_output_value(ty, value)
        {
            let observed = self.active_property(store, node, &name).cloned();
            outputs.insert(
                (self.bundle.nodes[index].identity.reload, name),
                NativeSample { value, observed },
            );
        }
    }

    /// Publishes a typed, accepted controller value for the next mount evaluation.
    pub fn publish_controller_output(
        &self,
        store: &mut DataStore,
        node: NodeId,
        name: &str,
        value: &UiValue,
    ) -> bool {
        let observed = self.active_property(store, node, name).cloned();
        self.publish_controller_sample(store, node, name, value, observed)
    }

    /// Pairs an accepted output with the raw input evaluated for the same frame.
    pub fn publish_controller_sample(
        &self,
        store: &mut DataStore,
        node: NodeId,
        name: &str,
        value: &UiValue,
        observed: Option<UiValue>,
    ) -> bool {
        if self.host.store != store.id() {
            return false;
        }
        let Some((native, ty)) = self.native_output(node, name) else {
            return false;
        };
        let Some([value_path, observed_path]) = native.paths else {
            return false;
        };
        let Some(value) = self.native_output_value(ty, value) else {
            return false;
        };
        store.set_bundle_sample_slot(value_path, Some(value))
            | store.set_bundle_sample_slot(observed_path, observed)
    }

    pub(super) fn refresh_linked_outputs(&mut self, tree: &mut UiTree, store: &DataStore) {
        for position in 0..self.bundle.port_schedule.ordered.len() {
            let ((index, _, slot), step) = self.bundle.port_schedule.ordered[position];
            if let Value::Live(binding) = step {
                self.evaluate_live(index, binding, store, tree);
            } else {
                let value = self.linked_parameter(
                    step,
                    self.bundle.port_schedule.read(index, slot),
                    store,
                    tree,
                );
                self.bundle.instances[index].parameters.insert(slot, value);
            }
        }
    }

    fn linked_parameter(
        &self,
        step: Value,
        read: Option<&Read>,
        store: &DataStore,
        tree: &mut UiTree,
    ) -> UiValue {
        match step {
            Value::Live(_) => None,
            Value::Actual(actual) => {
                let inputs = style::Inputs::app(
                    self,
                    store,
                    Some(actual.source),
                    actual.theme_parent,
                    Some(tree),
                );
                style::owned(&self.bundle.program, actual.binding, &inputs, tree)
            }
            Value::Output => read.and_then(|read| {
                if read.ty & NULLABLE_TYPE_BIT != 0
                    && !read.guards.iter().all(|guard| {
                        let scope = self.bundle.instances[guard.instance].theme_parent;
                        let inputs = style::Inputs::app(
                            self,
                            store,
                            Some(guard.instance),
                            scope,
                            Some(tree),
                        );
                        style::owned_dag(&self.bundle.program, guard.dag, &inputs, tree)
                            .and_then(|value| value.as_bool())
                            == Some(guard.sense)
                    })
                {
                    return None;
                }
                match &read.output {
                    Output::Component(binding) => binding
                        .slot
                        .and_then(|slot| self.bundle.instances[read.instance].values.get(&slot))
                        .cloned(),
                    Output::Native(output) => Some(output.value(self, store, tree, read.ty)),
                }
            }),
        }
        .unwrap_or_default()
    }
}
