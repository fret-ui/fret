use std::collections::BTreeSet;

use fret_core::{NodeId, PathId, PseudoState, UiTree};
use fret_loader::{
    OP_IS_PROVIDED, OP_LOAD_CONTAINER, OP_LOAD_CONTEXT, OP_LOAD_EXTERN, OP_LOAD_I18N,
    OP_LOAD_PARAM, OP_LOAD_PSEUDO_STATE, OP_LOAD_SCROLL_CAN_SCROLL, OP_LOAD_SCROLL_PROGRESS,
    OP_LOAD_STATE, OP_LOAD_TOKEN, TAINT_PUBLIC,
};
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BundleError, DataStore, MountedBundle, UiValue, WriteTarget, ports, rom, style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StyleOrigin {
    Skin,
    Inline,
    Caller,
    Mod,
}

impl StyleOrigin {
    fn name(self) -> &'static str {
        match self {
            Self::Skin => "skin",
            Self::Inline => "inline",
            Self::Caller => "caller",
            Self::Mod => "mod",
        }
    }
}

#[derive(PartialEq)]
pub(super) struct PropertySample {
    pub(super) key: SmolStr,
    pub(super) name: SmolStr,
    pub(super) origin: StyleOrigin,
    pub(super) published: PublishedValue,
}

impl PropertySample {
    pub(super) fn active_values_match(previous: &[Self], current: &[Self]) -> bool {
        previous.len() == current.len()
            && previous.iter().zip(current).all(|(a, b)| {
                a.key == b.key
                    && a.published.value == b.published.value
                    && a.published.known == b.published.known
            })
    }
}

#[derive(PartialEq)]
pub(super) struct PublishedValue {
    pub(super) value: Option<UiValue>,
    pub(super) reads: PropertyReads,
    pub(super) known: bool,
}

pub(super) struct ControlProperty {
    pub(super) key: SmolStr,
    pub(super) active: bool,
    pub(super) previous: Option<Option<UiValue>>,
    pub(super) published: PublishedValue,
}

pub(super) type PropertyReads = SmallVec<[(Option<usize>, u32); 4]>;

pub(super) struct Origins {
    pub(super) targets: SmallVec<[WriteTarget; 4]>,
    pub(super) native_outputs: SmallVec<[ports::PortSlot; 4]>,
    pub(super) virtual_rows: SmallVec<[usize; 4]>,
    pub(super) theme_schemas: [u64; 4],
    known: bool,
}

impl PublishedValue {
    fn public<'a>(
        &'a self,
        store: &DataStore,
        known: bool,
        paths: &[PathId],
    ) -> Option<&'a UiValue> {
        self.value.as_ref().filter(|_| {
            self.known
                && known
                && paths
                    .iter()
                    .all(|&path| !store.is_diagnostic_redacted(path))
        })
    }
}

impl MountedBundle {
    pub(crate) fn set_transition_value(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        node: NodeId,
        property: &str,
        value: Option<UiValue>,
    ) -> bool {
        use fret_loader::{
            NULLABLE_TYPE_BIT, TY_ANGLE_ID, TY_COLOR_ID, TY_LENGTH_ID, TY_NUMBER_ID,
            schema::AnimProp,
        };
        let Some(index) = self.live_node_index(node) else {
            return false;
        };
        if tree.is_exiting_snapshot(node) || self.nodes[index].secret {
            return false;
        }
        let property = crate::schema::canonical_property(&self.nodes[index].tag, property);
        let property = match property {
            "background" => "bg",
            "text-color" | "text_color" => "color",
            "border-color" => "border_color",
            "box-shadow" => "box_shadow",
            "scale-x" => "scale_x",
            "scale-y" => "scale_y",
            "origin-x" => "origin_x",
            "origin-y" => "origin_y",
            name => name,
        };
        let Some(prop) = AnimProp::from_name(property) else {
            return false;
        };
        let next = if let Some(mut value) = value {
            let ty = match prop {
                AnimProp::Bg | AnimProp::BorderColor | AnimProp::Color | AnimProp::Tint => {
                    TY_COLOR_ID
                }
                AnimProp::Rotate => TY_ANGLE_ID,
                AnimProp::X | AnimProp::Y => {
                    if let Some(px) = value.as_f64() {
                        value = UiValue::Length(fret_core::layout::Length::Px(px as f32));
                    }
                    TY_LENGTH_ID
                }
                AnimProp::Transform | AnimProp::Pivot | AnimProp::BoxShadow => {
                    let Some(ty) = self.nodes[index].props.iter().rev().find_map(|property| {
                        (self.bundle.string(property.binding.name) == Some(prop.as_str()))
                            .then(|| {
                                self.bundle
                                    .dag(property.binding.dag)
                                    .map(|dag| dag.result_ty)
                            })
                            .flatten()
                    }) else {
                        return false;
                    };
                    ty
                }
                _ => TY_NUMBER_ID,
            } | NULLABLE_TYPE_BIT;
            if matches!(ty & !NULLABLE_TYPE_BIT, TY_NUMBER_ID | TY_ANGLE_ID)
                && let Some(number) = value.as_f64()
            {
                value = UiValue::F64(number);
            }
            if !super::vm::accepts_ui(
                &self.bundle,
                &super::events::RecordFields(&self.record_fields),
                ty,
                &value,
            ) {
                return false;
            }
            Some((prop, ty, value))
        } else {
            None
        };
        match next {
            Some(next) => {
                let values = self.tables.transition_values.entry(node).or_default();
                if let Some(current) = values.iter_mut().find(|(key, _, _)| *key == prop) {
                    if *current == next {
                        return false;
                    }
                    *current = next;
                } else {
                    values.push(next);
                }
            }
            None => {
                use std::collections::hash_map::Entry;
                let Entry::Occupied(mut entry) = self.tables.transition_values.entry(node) else {
                    return false;
                };
                let values = entry.get_mut();
                let Some(position) = values.iter().position(|(key, _, _)| *key == prop) else {
                    return false;
                };
                values.remove(position);
                if values.is_empty() {
                    entry.remove();
                }
            }
        }
        self.refresh_transition_node(tree, store, index).is_ok()
    }
    #[doc(hidden)]
    pub fn visit_pending_control_bindings(
        &self,
        store: &DataStore,
        include: impl FnMut(NodeId, &str) -> bool,
        visit: impl FnMut(NodeId),
    ) {
        if let Some(dirty) = &self.invalidation {
            dirty.pending_controls(store, include, visit);
        }
    }

    pub(super) fn control_binding_readers(
        &self,
    ) -> rustc_hash::FxHashMap<PathId, Vec<(NodeId, SmolStr)>> {
        let mut readers = rustc_hash::FxHashMap::<_, Vec<_>>::default();
        for node in &self.nodes {
            if !node.captures_control_properties() {
                continue;
            }
            let mut register = |key: SmolStr, reads: PropertyReads| {
                for path in self.property_reads(&reads).1 {
                    readers
                        .entry(path)
                        .or_default()
                        .push((node.node, key.clone()));
                }
            };
            for prop in &node.props {
                if prop.directive.is_some() {
                    continue;
                }
                let Some(name) = self.bundle.string(prop.binding.name) else {
                    continue;
                };
                let mut reads: PropertyReads = node
                    .gates
                    .iter()
                    .chain(&prop.guards)
                    .map(|guard| (Some(guard.instance), guard.dag))
                    .collect();
                reads.push((Some(prop.instance), prop.binding.dag));
                register(style::property_key(&node.tag, name), reads);
            }
            for property in self
                .tables
                .control_properties
                .get(&node.node)
                .into_iter()
                .flatten()
            {
                register(property.key.clone(), property.published.reads.clone());
            }
        }
        for properties in readers.values_mut() {
            properties.sort_unstable();
            properties.dedup();
        }
        readers
    }

    pub(crate) fn property_is_bound(&self, id: NodeId, name: &str) -> bool {
        self.node_index(id).is_some_and(|index| {
            let node = &self.nodes[index];
            node.props
                .iter()
                .rev()
                .find(|prop| {
                    self.bundle.string(prop.binding.name).is_some_and(|key| {
                        style::property_matches(&node.tag, key, name)
                            || style::property_matches(&node.tag, name, key)
                    })
                })
                .is_some_and(|prop| super::rom::literal(&self.bundle, prop.binding.dag).is_none())
        })
    }

    pub(crate) fn control_property_names(&self, id: NodeId) -> impl Iterator<Item = &str> + '_ {
        let captured = self.tables.properties.get(&id);
        let control = self
            .tables
            .control_properties
            .get(&id)
            .filter(|_| captured.is_none());
        captured
            .into_iter()
            .flatten()
            .map(|sample| sample.key.as_str())
            .chain(
                control
                    .into_iter()
                    .flatten()
                    .filter(|sample| sample.active)
                    .map(|sample| sample.key.as_str()),
            )
    }
    pub(crate) fn virtual_row(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<(&str, u64, &crate::patch::VirtualItemKey)> {
        let row = self.virtual_row_root(tree, node)?;
        Some((&row.adapter, row.generation, &row.occupant.key))
    }

    fn virtual_row_root(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<&super::build::VirtualRowRoot> {
        let index = self.live_node_index(node)?;
        let parent = self.nodes[index]
            .parent
            .map_or(self.root, |index| self.nodes[index].node);
        (self.tree == tree.id() && tree.parent(node) == Some(parent)).then_some(())?;
        self.virtual_row_roots.get(&index)
    }

    pub(crate) fn virtual_cell_region(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<crate::patch::VirtualRegion> {
        self.virtual_row_root(tree, node)?.region
    }

    pub(crate) fn node_write_bindings(
        &self,
        node: NodeId,
    ) -> impl Iterator<Item = fret_core::WriteBinding> + '_ {
        self.live_node_index(node)
            .into_iter()
            .flat_map(|index| &self.nodes[index].writebacks)
            .filter_map(|(_, channel)| self.resolve_channel(channel))
    }

    pub(crate) fn virtual_write_scope(
        &self,
        tree: &UiTree,
        store: &DataStore,
        source: NodeId,
        lease: crate::patch::VirtualRowLease,
        path: PathId,
    ) -> Option<crate::patch::VirtualWriteScope> {
        (store.id() == self.store
            && self
                .node_write_bindings(source)
                .any(|binding| binding.path == path))
        .then_some(())?;
        let row = self.virtual_row_root(tree, lease.occupant().node)?;
        let snapshot = self.virtual_adapters.get(&row.adapter)?.as_window()?;
        let fields = &snapshot.item(row.occupant.row, row.occupant.column)?.fields;
        crate::patch::VirtualWriteScope::capture(
            store,
            lease,
            &row.occupant.key,
            fields,
            (source, tree.occupant_epoch(source)?.get(), path),
        )
    }

    pub(crate) fn virtual_viewport_snapshot(
        &self,
        node: NodeId,
    ) -> Option<&super::VirtualAdapterSnapshot> {
        let index = self.live_node_index(node)?;
        let mut adapters = self.virtual_budgets.get(&index)?.keys();
        let adapter = adapters.next()?;
        if adapters.next().is_some() {
            return None;
        }
        self.virtual_adapters.get(adapter)
    }

    pub(crate) fn authored_row_key(&self, store: &DataStore, node: NodeId) -> Option<u64> {
        let mut instance = self
            .nodes
            .iter()
            .find(|retained| retained.node == node)?
            .instance;
        loop {
            let frame = self.instances.get(instance)?;
            if let Some(inputs) = &frame.loop_inputs {
                let (dag, key) = inputs.row_key?;
                let (known, paths) =
                    self.property_reads(&smallvec::smallvec![(Some(instance), dag)]);
                return (known
                    && paths
                        .iter()
                        .all(|&path| !store.is_diagnostic_redacted(path)))
                .then_some(key);
            }
            instance = frame.caller?.0;
        }
    }

    /// Captures active declarations for one inspected occupant, including on untracked mounts.
    pub fn inspect_style(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        node: Option<NodeId>,
    ) -> Result<(), BundleError> {
        self.check_owner(tree, store)?;
        let occupant = node
            .filter(|&id| self.tag(id).is_some())
            .and_then(|id| tree.occupant_id(id));
        if self.tables.inspected_node == occupant {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.tables.inspected_node, occupant);
        if !self.capture_properties
            && let Some(previous) = previous
        {
            self.tables.properties.remove(&previous.node);
        }
        if let Some(occupant) = occupant {
            self.capture_inspected_node(tree, store, occupant.node)?;
        }
        Ok(())
    }

    /// Returns the last published public value for a property on a tracked node or host control.
    pub fn active_property(&self, store: &DataStore, id: NodeId, name: &str) -> Option<&UiValue> {
        if self.store != store.id() {
            return None;
        }
        let published = self.active_sample(id, name)?;
        let (known, paths) = self.property_reads(&published.reads);
        published.public(store, known, &paths)
    }

    /// Returns the lexical provider of a property that reads a single supplied context.
    pub fn property_context_provider(
        &self,
        tree: &UiTree,
        node: NodeId,
        name: &str,
    ) -> Option<fret_core::OccupantId> {
        if self.tree != tree.id() || !self.is_live_node(node) {
            return None;
        }
        let [(instance, dag)] = self.active_sample(node, name)?.reads.as_slice() else {
            return None;
        };
        let dag = self.bundle.dag(*dag)?;
        let mut sources = dag.sources();
        let source = sources.next()?;
        if source.opcode != OP_LOAD_CONTEXT || sources.next().is_some() || dag.taint != TAINT_PUBLIC
        {
            return None;
        }
        let slot = source.a;
        let frame = &self.instances[self.value_slot(*instance, OP_LOAD_CONTEXT, slot).0?];
        if !frame.provided.contains(&slot) {
            return None;
        }
        let provider = frame
            .live_bindings
            .iter()
            .find_map(|binding| match binding {
                super::LiveBinding::Context {
                    slot: target,
                    theme_parent,
                    ..
                } if *target == slot => *theme_parent,
                _ => None,
            })?;
        let provider = self.nodes.get(provider)?;
        (!provider.exiting)
            .then(|| tree.occupant_id(provider.node))
            .flatten()
    }

    pub(super) fn published_presence(&self, index: usize) -> Option<bool> {
        // The verified property sample is already projected when the replacement's
        // Store paths are still being assigned. Compare those two published samples.
        let sample = self.active_sample(self.nodes[index].node, self.presence_property(index)?)?;
        sample
            .known
            .then_some(sample.value.as_ref()?.as_bool())
            .flatten()
    }

    pub(super) fn candidate_property(
        &self,
        previous: Option<&super::reload::PriorState<'_>>,
        store: &DataStore,
        id: NodeId,
        name: &str,
    ) -> Option<&UiValue> {
        let published = self.active_sample(id, name)?;
        let origins = self.walk_property_reads(&mut published.reads.clone());
        let public = origins.known
            && origins.targets.into_iter().all(|target| {
                let path = match target {
                    WriteTarget::Extern(path) => Some(path),
                    _ => previous.and_then(|previous| {
                        super::reload::prior_diagnostic_path(self, previous, target)
                    }),
                };
                path.is_none_or(|path| !store.is_diagnostic_redacted(path))
            });
        published.public(store, public, &[])
    }

    pub(crate) fn a11y_wins_hidden(&self, id: NodeId) -> bool {
        self.tables.properties.get(&id).is_some_and(|samples| {
            samples
                .iter()
                .rev()
                .find(|sample| matches!(sample.key.as_str(), "a11y" | "aria-hidden"))
                .is_some_and(|sample| sample.key == "a11y")
        })
    }

    fn active_sample(&self, id: NodeId, name: &str) -> Option<&PublishedValue> {
        let tag = self.tag(id)?;
        self.tables
            .properties
            .get(&id)
            .and_then(|samples| {
                samples
                    .iter()
                    .find(|sample| style::property_matches(tag, name, &sample.key))
            })
            .map(|sample| &sample.published)
            .or_else(|| {
                self.tables
                    .control_properties
                    .get(&id)?
                    .iter()
                    .find(|property| {
                        property.active && style::property_matches(tag, name, &property.key)
                    })
                    .map(|property| &property.published)
            })
    }

    /// Reports whether the mount has an active declaration even when its value is unavailable.
    pub fn has_active_property(&self, id: NodeId, name: &str) -> bool {
        let Some(tag) = self.tag(id) else {
            return false;
        };
        self.tables.properties.get(&id).is_some_and(|samples| {
            samples
                .iter()
                .any(|sample| style::property_matches(tag, name, &sample.key))
        }) || self
            .tables
            .control_properties
            .get(&id)
            .is_some_and(|properties| {
                properties.iter().any(|property| {
                    property.active && style::property_matches(tag, name, &property.key)
                })
            })
    }

    /// Returns the last evaluated property name, value, origin and reactive reads.
    /// Private or diagnostically redacted values are omitted.
    pub fn style_trace<'a>(
        &'a self,
        tree: &UiTree,
        store: &'a DataStore,
        node: NodeId,
    ) -> Option<impl Iterator<Item = (&'a str, Option<&'a UiValue>, &'static str, Vec<PathId>)>>
    {
        self.check_owner(tree, store).ok()?;
        tree.kind(node)?;
        self.tag(node)?;
        if tree.is_exiting_snapshot(node) {
            return None;
        }
        let samples = self
            .tables
            .preview_properties
            .get(&node)
            .or_else(|| self.tables.properties.get(&node))?;
        Some(samples.iter().map(|sample| {
            let (known, dependencies) = self.property_reads(&sample.published.reads);
            let value = sample.published.public(store, known, &dependencies);
            (
                sample.name.as_str(),
                value,
                sample.origin.name(),
                dependencies.into_vec(),
            )
        }))
    }

    fn property_reads(&self, reads: &PropertyReads) -> (bool, SmallVec<[PathId; 4]>) {
        let origins = self.walk_property_reads(&mut reads.clone());
        let mut known = origins.known;
        let mut paths: SmallVec<[_; 4]> = origins
            .targets
            .into_iter()
            .filter_map(|target| {
                let path = self.diagnostic_target_path(target);
                known &= path.is_some();
                path
            })
            .collect();
        paths.sort_unstable();
        paths.dedup();
        (known, paths)
    }

    pub(super) fn public_property_sample<'a>(
        &self,
        store: &DataStore,
        sample: &'a PropertySample,
    ) -> Option<&'a UiValue> {
        let (known, paths) = self.property_reads(&sample.published.reads);
        sample.published.public(store, known, &paths)
    }

    pub(super) fn walk_property_reads(&self, pending: &mut PropertyReads) -> Origins {
        let mut origins = Origins {
            targets: SmallVec::new(),
            native_outputs: SmallVec::new(),
            virtual_rows: SmallVec::new(),
            theme_schemas: [0; 4],
            known: true,
        };
        let mut visited = SmallVec::<[_; 8]>::new();
        while let Some((instance, id)) = pending.pop() {
            if visited.contains(&(instance, id)) {
                continue;
            }
            visited.push((instance, id));
            let Some(dag) = self.bundle.dag(id) else {
                origins.known = false;
                continue;
            };
            origins.known &= dag.taint == TAINT_PUBLIC;
            for source in dag.sources() {
                if source.opcode == OP_LOAD_TOKEN && (2..256).contains(&source.a) {
                    let schema = usize::from(source.a);
                    origins.theme_schemas[schema / 64] |= 1 << (schema % 64);
                }
                let known =
                    self.trace_source(instance, source.opcode, source.a, pending, &mut origins);
                origins.known &= known;
            }
        }
        origins
    }

    pub(super) fn collect_structure_reads(
        &mut self,
        dags: impl IntoIterator<Item = (usize, u32)>,
    ) -> BTreeSet<WriteTarget> {
        let origins = self.walk_property_reads(
            &mut dags
                .into_iter()
                .map(|(instance, dag)| (Some(instance), dag))
                .collect(),
        );
        self.port_schedule.watch_native(origins.native_outputs);
        self.structural_virtual_rows.extend(origins.virtual_rows);
        self.extend_structural_theme_schemas(origins.theme_schemas);
        origins.targets.into_iter().collect()
    }

    pub(super) fn extend_structural_theme_schemas(&mut self, schemas: [u64; 4]) {
        for (mask, schemas) in self.structural_theme_schemas.iter_mut().zip(schemas) {
            *mask |= schemas;
        }
    }

    fn trace_source(
        &self,
        mut instance: Option<usize>,
        opcode: u8,
        slot: u16,
        pending: &mut PropertyReads,
        origins: &mut Origins,
    ) -> bool {
        match opcode {
            OP_LOAD_EXTERN => {
                let Some(path) = self.extern_path(slot) else {
                    return false;
                };
                origins.targets.push(WriteTarget::Extern(path));
                return true;
            }
            OP_LOAD_TOKEN
            | OP_LOAD_PSEUDO_STATE
            | OP_LOAD_CONTAINER
            | OP_LOAD_SCROLL_PROGRESS
            | OP_LOAD_SCROLL_CAN_SCROLL
            | OP_LOAD_I18N
            | OP_IS_PROVIDED => return true,
            OP_LOAD_PARAM | OP_LOAD_STATE | OP_LOAD_CONTEXT => {}
            _ => return false,
        }
        instance = self.value_slot(instance, opcode, slot).0;
        while let Some(index) = instance {
            let Some(frame) = self.instances.get(index) else {
                return false;
            };
            if opcode == OP_LOAD_PARAM {
                if let Some(read) = self.port_schedule.read(index, slot) {
                    match &read.output {
                        ports::Output::Component(binding) => {
                            pending.push((Some(read.instance), binding.dag))
                        }
                        ports::Output::Native(output) => {
                            origins.native_outputs.push((index, slot));
                            origins
                                .targets
                                .extend(output.paths().map(WriteTarget::Extern));
                            pending.extend(
                                output
                                    .reads(self)
                                    .map(|(instance, dag)| (Some(instance), dag)),
                            );
                        }
                    }
                    pending.extend(
                        read.guards
                            .iter()
                            .map(|guard| (Some(guard.instance), guard.dag)),
                    );
                    return true;
                }
                if let Some(loop_inputs) = &frame.loop_inputs
                    && [loop_inputs.item, loop_inputs.index].contains(&Some(slot))
                {
                    if let Some(dag) = loop_inputs.source {
                        pending.push((Some(loop_inputs.parent), dag));
                    } else {
                        origins.virtual_rows.push(loop_inputs.frame);
                    }
                    return true;
                }
                if let Some(actual) = frame.actuals.iter().find(|actual| actual.slot == slot) {
                    pending.push((Some(actual.source), actual.binding.dag));
                    return true;
                }
                if let Some(channel) = frame.channels.get(&slot)
                    && let WriteTarget::Backing {
                        instance: backing,
                        slot,
                    } = channel.target
                {
                    origins.targets.push(channel.target);
                    let owner = &self.rom.owners[&self.instances[backing].owner];
                    let Some((_, _, Some(default), _)) =
                        super::build::parameters(&self.bundle, owner)
                            .ok()
                            .and_then(|parameters| {
                                parameters.into_iter().find(|&(key, ..)| key == slot)
                            })
                    else {
                        return false;
                    };
                    pending.push((Some(backing), default.dag));
                    return true;
                }
                if frame.host_parameters.contains(&slot) {
                    return true;
                }
            } else if let Some(live) = frame
                .live_bindings
                .iter()
                .copied()
                .find(|binding| binding.target() == Some((opcode, slot)))
            {
                let (origin, _, binding) = live.input(Some(index));
                pending.push((origin, binding.dag));
                return true;
            }
            if opcode == OP_LOAD_PARAM {
                if let Some(parent) = frame.lexical_parent {
                    instance = Some(parent);
                    continue;
                }
                return self.absent_output(index, slot).is_some();
            }
            if opcode == OP_LOAD_STATE {
                let owner = &self.rom.owners[&frame.owner];
                if let Some(binding) = owner
                    .records
                    .iter()
                    .filter(|record| record.tag == rom::STATE)
                    .flat_map(|record| owner.refs(record))
                    .find(|binding| binding.slot == Some(slot))
                {
                    origins.targets.push(WriteTarget::State {
                        instance: frame.state_scope,
                        slot,
                    });
                    pending.push((Some(index), binding.dag));
                    return true;
                }
            }
            break;
        }
        if opcode == OP_LOAD_STATE {
            for owner in self.rom.globals.iter().map(|id| &self.rom.owners[id]) {
                let record = &owner.records[0];
                if record.tag != rom::EXTERN
                    && let Some(binding) = owner
                        .refs(record)
                        .find(|binding| binding.slot == Some(slot))
                {
                    if record.tag == rom::STATE {
                        // State targets fall back to the shared global slot.
                        origins.targets.push(WriteTarget::State {
                            instance: usize::MAX,
                            slot,
                        });
                    }
                    pending.push((None, binding.dag));
                    return true;
                }
            }
        }
        false
    }

    /// Forces presentation predicates for an authored node until cleared.
    pub fn force_pseudo(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        node: NodeId,
        mask: Option<PseudoState>,
    ) -> Result<bool, BundleError> {
        self.check_owner(tree, store)?;
        let Some(occupant) = tree
            .occupant_id(node)
            .filter(|_| self.tag(node).is_some() && !tree.is_exiting_snapshot(node))
        else {
            return Ok(false);
        };
        let next = mask
            .filter(|mask| !mask.is_empty())
            .map(|mask| (occupant, mask));
        let previous = self.tables.pseudo_previews.remove(&node);
        self.tables
            .pseudo_previews
            .extend(next.map(|preview| (node, preview)));
        if previous != next
            && let Err(error) = self.refresh_pseudo_preview(tree, store)
        {
            self.tables.pseudo_previews.remove(&node);
            self.tables
                .pseudo_previews
                .extend(previous.map(|preview| (node, preview)));
            return Err(error);
        }
        Ok(true)
    }

    pub(super) fn preview_pseudo(&self, tree: &UiTree, node: NodeId) -> PseudoState {
        self.tables
            .pseudo_previews
            .get(&node)
            .filter(|(occupant, _)| occupant.is_live_in(tree))
            .map_or_else(PseudoState::empty, |(_, mask)| *mask)
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use fret_compiler::{CompileOptions, HostTypes, MemoryPackageFs, compile_package};
    use fret_core::{
        InputEvent, NodeId, NodeKind, PseudoState, UiTree,
        layout::{DisplayMode, LayoutPass, ViewportMetrics},
        paint::{PaintCache, extract_draw_list},
        runtime::ModRuntimeState,
        text::TextLayoutCache,
    };
    use fret_loader::MountProfile;
    use fret_render::{DrawCmd, DrawList, MaterialId};

    use crate::{
        DataStore, PathPrivacy, UiValue,
        runtime::{BundleMaterialBinding, BundleMountOptions, FretBundle, ModArchive},
        schema::{UniformDescriptor, UniformType},
    };

    fn app_and_mod(source: &str, patch: &str) -> (FretBundle, ModArchive, HostTypes) {
        let mut fs = MemoryPackageFs::new();
        for (name, source) in [
            ("fret.toml", "[workspace]\nmembers = ['host', 'patch']\n"),
            (
                "host/fret.toml",
                "[package]\nname = 'inspection_app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[exports]\n'.' = 'src/main.fret'\n",
            ),
            ("host/src/main.fret", source),
            (
                "patch/fret.toml",
                "[package]\nname = 'inspection_patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'inspection_app'\ntarget_version = '>=1.0, <2.0'\n",
            ),
            ("patch/src/main.fret", patch),
        ] {
            fs.insert_text(name, source);
        }
        let app = compile_package(&fs, "host", None, &CompileOptions::default());
        let app_bytes = app.fretb.unwrap_or_else(|| panic!("{:?}", app.diagnostics));
        let bundle = FretBundle::from_fretb(&app_bytes, &MountProfile::default()).unwrap();
        let patch = compile_package(
            &fs,
            "patch",
            None,
            &CompileOptions::default().with_pack_mod(true),
        );
        let bytes = patch
            .fretpak
            .unwrap_or_else(|| panic!("{:?}", patch.diagnostics));
        (
            bundle,
            ModArchive::from_fretpak(&bytes, &MountProfile::default()).unwrap(),
            app.host_types,
        )
    }

    #[test]
    fn bounded_recursion_preserves_survivor_names_and_broadcasts_mod_parts() {
        let compile = |depth| {
            let source = format!(
                r#"@fret(1)
export component App() @max_depth({depth}, remaining as rem) {{
    state snapshot: Int = rem
    col &level(opacity: snapshot == 0 ? 0.125 : 0.25) as export part level: Skin<Paint> {{
        if rem > 0 {{ App() }}
    }}
}}
"#
            );
            app_and_mod(
                &source,
                "@fret(1)\n@mod override App { part level { opacity: 0.75 } }",
            )
        };
        let (bundle, archive, _) = compile(4);
        let (replacement, _, _) = compile(5);
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let options = || BundleMountOptions {
            package: Some("inspection_app"),
            ..Default::default()
        };
        let mut mount = bundle
            .mount("App", &mut tree, &mut store, options())
            .unwrap();
        let survivor_hashes = |mount: &super::MountedBundle| {
            mount
                .rom
                .survivors
                .keys()
                .map(|(_, hash, _)| *hash)
                .collect::<Vec<_>>()
        };
        let levels = |tree: &UiTree, root| {
            std::iter::successors(Some(root), |node| tree.children(*node).first().copied())
                .collect::<Vec<_>>()
        };
        let hashes = survivor_hashes(&mount);
        let original = levels(&tree, mount.named_node("level").unwrap());
        assert_eq!(hashes.len(), 4);
        assert_eq!(original.len(), 4);
        assert_eq!(tree.style(original[3]).unwrap().opacity, 0.125);

        assert!(
            mount
                .mount_mod(&archive, &mut tree, &mut store)
                .unwrap()
                .id
                .is_some()
        );
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(
            original
                .iter()
                .all(|&node| tree.style(node).unwrap().opacity == 0.75)
        );

        mount
            .reload_streaming(&replacement, "App", &mut tree, &mut store, options())
            .unwrap();
        let expanded = levels(&tree, mount.named_node("level").unwrap());
        let expanded_hashes = survivor_hashes(&mount);
        assert_eq!(expanded_hashes.len(), 5);
        assert!(hashes.iter().all(|hash| expanded_hashes.contains(hash)));
        assert_eq!(expanded.len(), 5);
        assert_eq!(expanded[..original.len()], original);
        assert!(
            expanded
                .iter()
                .all(|&node| tree.style(node).unwrap().opacity == 0.75)
        );
    }

    #[test]
    fn unseeded_externs_follow_the_selected_entry_and_distinguish_explicit_null() {
        let (bundle, _, _) = app_and_mod(
            r#"@fret(1)
extern readonly title: String = "host.title"
extern readonly hint: String? = "host.hint"
extern readonly other: String = "other"
component Child() { text(hint ?? title) }
export component App() { col as export part root { Child(); Child() } }
export component Other() { text(other) }
"#,
            "@fret(1)\n@mod override App { part root { opacity: 0.8 } }",
        );
        let mut store = DataStore::new();
        let title = store.path("host.title");
        let missing = bundle.unseeded_externs("App", &store).unwrap();
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0].name(), "host.hint");
        assert!(missing[0].is_nullable());
        assert_eq!(missing[1].name(), "host.title");
        assert!(missing[1].is_required());
        assert_eq!(missing[1].type_id(), fret_loader::TY_STRING_ID);
        assert!(store.find_path("host.hint").is_none());
        assert_eq!(
            bundle.unseeded_externs("Other", &store).unwrap()[0].name(),
            "other"
        );
        let hint = store.path("host.hint");
        let mut tree = UiTree::new();
        let mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[title, hint]),
            )
            .unwrap();
        assert_eq!(mount.unseeded_externs(&store).unwrap(), missing);
        let _ = store.set(hint, UiValue::Null);
        assert_eq!(mount.unseeded_externs(&store).unwrap(), &missing[1..]);
        assert!(store.set(title, "Title".into()));
        assert!(mount.unseeded_externs(&store).unwrap().is_empty());
        let foreign_store = DataStore::new();
        assert!(mount.unseeded_externs(&foreign_store).is_err());
    }

    #[test]
    fn unseeded_externs_traces_global_computed_isolates_context_and_checks_virtual_adapters() {
        use std::sync::Arc;

        use crate::{
            ValueKey,
            patch::{
                VirtualAdapterError, VirtualAdapters, VirtualAxis, VirtualAxisSize,
                VirtualAxisWindow, VirtualKeyOracle, VirtualRevision, VirtualWindowItem,
                VirtualWindowSnapshot,
            },
        };

        #[derive(Debug)]
        struct SingleRowOracle(VirtualRevision);

        impl VirtualKeyOracle for SingleRowOracle {
            fn revision(&self) -> VirtualRevision {
                self.0
            }

            fn key_at(
                &self,
                revision: VirtualRevision,
                axis: VirtualAxis,
                index: usize,
            ) -> Result<Option<ValueKey>, VirtualAdapterError> {
                Ok(
                    (revision == self.0 && axis == VirtualAxis::Row && index == 0)
                        .then_some(ValueKey::I64(0)),
                )
            }

            fn index_of(
                &self,
                revision: VirtualRevision,
                axis: VirtualAxis,
                key: &ValueKey,
            ) -> Result<Option<usize>, VirtualAdapterError> {
                Ok(
                    (revision == self.0 && axis == VirtualAxis::Row && *key == ValueKey::I64(0))
                        .then_some(0),
                )
            }
        }

        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly via_computed: String = "host.via_computed"
extern readonly unrelated_state_ext: String = "host.unrelated_state_ext"
extern readonly rows: VirtualAdapter<Int> = "host.rows"
state unrelated_global: String = unrelated_state_ext
computed derived_mid: String = via_computed
computed derived_title: String = derived_mid
context theme_name: String
component ContextReader() {
    consume theme_name as name: String = "default"
    text(name)
}
export component ComputedEntry() {
    text(derived_title)
}
export component ContextOnly() {
    col {
        provide theme_name: "dark"
        ContextReader()
    }
}
export component UnrelatedStateEntry() {
    text(unrelated_global)
}
export component VirtualEntry(show: Bool = false) {
    scroll_view(w: 120dp, h: 60dp) {
        if show {
            for item in @virtual(rows, extent: 20dp, capacity: 4, overscan: 0) {
                text(f"{item}")
            }
        }
    }
}
"#,
        )
        .unwrap();

        let mut store = DataStore::new();
        // A-P2-1: global computed chain transitively traces extern dependencies.
        let computed_missing = bundle.unseeded_externs("ComputedEntry", &store).unwrap();
        assert_eq!(computed_missing.len(), 1);
        assert_eq!(computed_missing[0].name(), "host.via_computed");
        assert!(!computed_missing[0].is_virtual_adapter());

        // A-P2-2: OP_LOAD_CONTEXT slot must not index into global state slots.
        assert!(
            bundle
                .unseeded_externs("ContextOnly", &store)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            bundle
                .unseeded_externs("UnrelatedStateEntry", &store)
                .unwrap()[0]
                .name(),
            "host.unrelated_state_ext"
        );

        // A-P2-3: VirtualAdapter externs are validated against VirtualAdapters, not DataStore.
        let fake_store_path = store.path("host.rows");
        assert!(store.set(fake_store_path, "not-an-adapter".into()));
        let missing_virtual = bundle.unseeded_externs("VirtualEntry", &store).unwrap();
        assert_eq!(missing_virtual.len(), 1);
        assert_eq!(missing_virtual[0].name(), "host.rows");
        assert!(missing_virtual[0].is_virtual_adapter());

        let mut adapters = VirtualAdapters::default();
        assert_eq!(
            bundle
                .unseeded_externs_with_adapters("VirtualEntry", &store, &adapters)
                .unwrap(),
            missing_virtual
        );
        let revision = VirtualRevision {
            generation: 1,
            revision: 1,
        };
        let snapshot = VirtualWindowSnapshot::new(
            revision,
            Arc::new(SingleRowOracle(revision)),
            VirtualAxisWindow {
                count: 1,
                visible: 0..1,
                sticky: Vec::new(),
                pinned: Vec::new(),
                sizes: VirtualAxisSize::Fixed(20.0),
            },
            None,
            [VirtualWindowItem {
                row: 0,
                column: None,
                value: UiValue::I64(1),
                fields: Vec::new(),
            }],
        )
        .unwrap();
        adapters.insert("host.rows", snapshot).unwrap();
        assert!(
            bundle
                .unseeded_externs_with_adapters("VirtualEntry", &store, &adapters)
                .unwrap()
                .is_empty()
        );

        let mut tree = UiTree::new();
        let mount_without = bundle
            .mount(
                "VirtualEntry",
                &mut tree,
                &mut store,
                BundleMountOptions::default(),
            )
            .unwrap();
        assert_eq!(
            mount_without.unseeded_externs(&store).unwrap(),
            missing_virtual
        );

        let mut tree_with = UiTree::new();
        let mount_with = bundle
            .mount(
                "VirtualEntry",
                &mut tree_with,
                &mut store,
                BundleMountOptions::default().with_virtual_adapters(&adapters),
            )
            .unwrap();
        assert!(mount_with.unseeded_externs(&store).unwrap().is_empty());

        // A-P2-4: MountedBundle::unseeded_externs rejects a foreign DataStore.
        let other_store = DataStore::new();
        assert!(mount_with.unseeded_externs(&other_store).is_err());
    }

    #[test]
    fn style_trace_follows_visual_projection_mods_and_runtime_redaction() {
        let (bundle, archive, _) = app_and_mod(
            r#"@fret(1)
extern readonly alpha: Number = "alpha"
extern readonly rows: List<Number> = "rows"
component Probe(inout level: Number = alpha) {
    out result: Number = level
    frame &backed(opacity: level)
}
skin Fade {
    opacity: 0.5
    when .hover { opacity: 0.625 }
}
export component App() {
    col &content {
        button &trigger(w: 60dp, h: 20dp)
        Probe &probe()
        frame &via_port(opacity: &probe.result)
        for item, index in rows key index {
            frame(opacity: item, z_index: index)
        }
        frame &sample(w: 60dp, h: 20dp, skin: Fade, border_color: with_alpha(#fff, ratio(alpha)))
            @visual_from(&trigger, .hover, .focus_visible) as export part sample: Skin<Paint> {
            when .focus_visible { opacity: alpha }
        }
    }
}"#,
            "@fret(1)\n@mod override App { part sample { when .hover { opacity: 0.875 } } }",
        );

        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let alpha = store.path("alpha");
        let rows = store.path("rows");
        assert!(store.set(alpha, 0.75.into()));
        assert!(store.set(rows, UiValue::List([0.625.into()].into())));
        let paths: Vec<_> = (0..2)
            .map(|index| {
                let hash = bundle
                    .host_bus()
                    .unwrap()
                    .extern_slot(index)
                    .unwrap()
                    .key_hash;
                if hash == fret_loader::blake3_64(b"alpha") {
                    alpha
                } else {
                    rows
                }
            })
            .collect();
        let mut mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    package: Some("inspection_app"),
                    extern_paths: &paths,
                    ..Default::default()
                },
            )
            .unwrap();
        let sample = mount.named_node("sample").unwrap();
        let trigger = mount.named_node("trigger").unwrap();
        let opacity = |mount: &super::MountedBundle, tree: &UiTree, store: &DataStore| {
            mount
                .style_trace(tree, store, sample)
                .unwrap()
                .find(|(name, ..)| *name == "opacity")
                .map(|(_, value, origin, dependencies)| (value.cloned(), origin, dependencies))
                .unwrap()
        };

        assert!(mount.style_trace(&tree, &store, sample).is_none());
        mount
            .inspect_style(&mut tree, &store, Some(sample))
            .unwrap();
        assert_eq!(
            opacity(&mount, &tree, &store),
            (Some(0.5.into()), "skin", vec![])
        );
        let actual = tree.pseudo_state(trigger);
        assert!(
            mount
                .force_pseudo(&mut tree, &store, trigger, Some(PseudoState::HOVERED))
                .unwrap()
        );
        assert_eq!(tree.pseudo_state(trigger), actual);
        assert_eq!(tree.style(sample).unwrap().opacity, 0.625);
        let layer = mount
            .mount_mod(&archive, &mut tree, &mut store)
            .unwrap()
            .id
            .unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            opacity(&mount, &tree, &store),
            (Some(0.875.into()), "mod", vec![])
        );
        assert!(
            mount
                .force_pseudo(&mut tree, &store, trigger, Some(PseudoState::FOCUS_VISIBLE))
                .unwrap()
        );
        assert_eq!(
            opacity(&mount, &tree, &store),
            (Some(UiValue::F64(0.75)), "inline", vec![alpha])
        );
        assert!(store.set_privacy(alpha, PathPrivacy::Secret));
        assert_eq!(tree.mod_runtime_state(layer), Some(ModRuntimeState::Active));
        assert_eq!(mount.active_property(&store, sample, "border_color"), None);
        assert_eq!(
            opacity(&mount, &tree, &store),
            (None, "inline", vec![alpha])
        );
        let backing = mount.named_node("probe").unwrap();
        let port = mount.named_node("via_port").unwrap();
        let row = tree.children(mount.named_node("content").unwrap())[3];
        for (id, property, path, expected) in [
            (backing, "opacity", alpha, UiValue::F64(0.75)),
            (port, "opacity", alpha, UiValue::F64(0.75)),
            (row, "opacity", rows, UiValue::F64(0.625)),
            (row, "z_index", rows, UiValue::I64(0)),
        ] {
            mount.inspect_style(&mut tree, &store, Some(id)).unwrap();
            assert!(
                store.set_privacy(path, PathPrivacy::Public)
                    || store.privacy(path) == Some(PathPrivacy::Public)
            );
            assert_eq!(mount.active_property(&store, id, property), Some(&expected));
            assert!(store.set_privacy(path, PathPrivacy::Secret));
            assert_eq!(mount.active_property(&store, id, property), None);
            let (_, value, _, reads) = mount
                .style_trace(&tree, &store, id)
                .unwrap()
                .find(|(name, ..)| *name == property)
                .unwrap();
            assert!(reads.contains(&path));
            assert_eq!(value, None);
        }
        assert!(
            mount
                .force_pseudo(&mut tree, &store, trigger, None)
                .unwrap()
        );
        assert_eq!(tree.style(sample).unwrap().opacity, 0.5);
        mount.inspect_style(&mut tree, &store, None).unwrap();
        assert!(mount.style_trace(&tree, &store, sample).is_none());
    }

    #[test]
    fn forced_visibility_and_mod_usage_do_not_change_live_input_or_quotas() {
        let (bundle, archive, _) = app_and_mod(
            r#"@fret(1)
export component Card() {
    frame &paint(w: 30dp, h: 20dp) as export part paint: Skin<Paint, Composite>
}
export component App() {
    col {
        text_input &edit(value: "original", w: 160dp, h: 32dp) {
            when .hover { display: .none }
        }
        Card &first()
        Card &second()
    }
}"#,
            r#"@fret(1)
@mod override Card {
    part paint { when .hover { backdrop_blur: 4dp; opacity: 0.75 } }
}"#,
        );
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mount = bundle
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    package: Some("inspection_app"),
                    ..Default::default()
                },
            )
            .unwrap();
        let layer = mount
            .mount_mod(&archive, &mut tree, &mut store)
            .unwrap()
            .id
            .unwrap();
        let [edit, first, second] =
            ["edit", "first", "second"].map(|name| mount.named_node(name).unwrap());
        mount.flush(&mut tree, &mut store).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])));
        assert!(tree.set_focus_in(mount.root(), edit));
        assert!(
            tree.dispatch(
                mount.root(),
                InputEvent::TextCommit(" draft".into()),
                Default::default()
            )
            .consumed
        );
        let draft = tree.text_edit(edit).unwrap().draft().to_owned();
        for node in [edit, first, second] {
            assert!(
                mount
                    .force_pseudo(&mut tree, &store, node, Some(PseudoState::HOVERED))
                    .unwrap()
            );
        }
        assert_eq!(tree.style(edit).unwrap().display_mode, DisplayMode::Auto);
        assert_eq!(tree.style(first).unwrap().opacity, 0.75);
        assert_eq!(tree.mod_runtime_state(layer), Some(ModRuntimeState::Active));
        mount.flush(&mut tree, &mut store).unwrap();
        for node in [edit, first, second] {
            assert!(mount.force_pseudo(&mut tree, &store, node, None).unwrap());
        }
        assert!(tree.is_text_editing(edit));
        assert_eq!(tree.focused(), Some(edit));
        assert_eq!(tree.text_edit(edit).unwrap().draft(), draft);
        assert_eq!(tree.style(first).unwrap().opacity, 1.0);
        assert_eq!(tree.mod_runtime_state(layer), Some(ModRuntimeState::Active));
        assert!(tree.check_mod_frame_quotas().is_empty());
        for node in [first, second] {
            tree.set_pseudo_state(node, PseudoState::HOVERED, true);
        }
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.mod_runtime_state(layer),
            Some(ModRuntimeState::Quarantined)
        );
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.mod_runtime_state(layer),
            Some(ModRuntimeState::RolledBack)
        );
    }

    fn material_binding(
        store: &mut DataStore,
        name: &str,
        id: MaterialId,
    ) -> BundleMaterialBinding {
        let path = store.path(name);
        assert!(store.set(path, 0.into()));
        let fields = [("z", 0), ("a", 4)].map(|(name, offset)| UniformDescriptor {
            name: name.into(),
            kind: UniformType::Float,
            offset,
            required: true,
            semantic: None,
            default: None,
        });
        let binding = BundleMaterialBinding::new(name, path, &fields).unwrap();
        let generation = store
            .material_registry_mut()
            .register(id, binding.layout().clone())
            .unwrap();
        assert!(store.set_registered_material(path, id, generation).unwrap());
        binding
    }

    fn material_draws(tree: &mut UiTree, root: NodeId) -> Vec<(MaterialId, [f32; 2])> {
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])));
        let mut draw = DrawList::new();
        extract_draw_list(
            tree,
            root,
            &mut TextLayoutCache::new(),
            &mut PaintCache::new(),
            1.0,
            &mut draw,
        );
        draw.commands()
            .iter()
            .filter_map(|command| {
                let DrawCmd::CustomMaterial {
                    material, payload, ..
                } = command
                else {
                    return None;
                };
                let bytes = draw.material_payload(*payload).unwrap();
                Some((
                    *material,
                    [0, 4].map(|offset| {
                        f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
                    }),
                ))
            })
            .collect()
    }

    #[test]
    fn mod_material_uses_composite_capability_and_keeps_the_app_fallback() {
        let (app, patch, types) = app_and_mod(
            r#"@fret(1)
struct Params { z: Number, a: Number }
export component App() {
    let params: Params = {a: 1.0, z: 2.0}
    frame &sample(w: 100dp, h: 40dp) as export part sample: Skin<Composite>
        @material("base", params: params) {}
}"#,
            r#"@fret(1)
struct Params { z: Number, a: Number }
const params: Params = {a: 3.0, z: 4.0}
@mod override App {
    part sample { @material("override", params: params) }
}"#,
        );
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [original, override_id] = [MaterialId(17), MaterialId(18)];
        let materials = [
            material_binding(&mut store, "base", original),
            material_binding(&mut store, "override", override_id),
        ];
        let (&ty, record) = types
            .nominal
            .iter()
            .find(|(_, ty)| {
                ty.kind == fret_loader::NominalTypeKind::Struct
                    && ty
                        .members
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .eq(["z", "a"])
            })
            .unwrap();
        let fields: Vec<_> = record
            .members
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let mut mount = app
            .mount(
                "App",
                &mut tree,
                &mut store,
                BundleMountOptions {
                    package: Some("inspection_app"),
                    materials: &materials,
                    record_fields: &[(ty, &fields)],
                    ..Default::default()
                },
            )
            .unwrap();
        let root = mount.root();
        assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
        let layer = mount
            .mount_mod(&patch, &mut tree, &mut store)
            .unwrap()
            .id
            .unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(material_draws(&mut tree, root), [(override_id, [4.0, 3.0])]);
        let path = store.find_path("override").unwrap();
        assert!(store.set(path, 0.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
        let wrong_layout = BundleMaterialBinding::new(
            "override",
            path,
            &[UniformDescriptor {
                name: "a".into(),
                kind: UniformType::Float,
                offset: 0,
                required: true,
                semantic: None,
                default: None,
            }],
        )
        .unwrap();
        let generation = store
            .material_registry_mut()
            .register(override_id, wrong_layout.layout().clone())
            .unwrap();
        assert!(
            store
                .set_registered_material(path, override_id, generation)
                .unwrap()
        );
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
        assert!(mount.unmount_mod(layer, &mut tree).unwrap());
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(material_draws(&mut tree, root), [(original, [2.0, 1.0])]);
    }

    #[test]
    fn reopened_row_clears_a_now_pending_material_projection() {
        use crate::patch::MountOptions;

        let app = crate::parse_blueprint(
            r#"@fret(1)
extern readonly rows: List<Int>
keyframes leave { to { opacity: 0.0 } }
export component App() {
    col &list {
        for item in rows key item {
            frame(w: 100dp, h: 24dp, bg: #fff)
                @material("ink", params: {a: 1.0, z: 2.0})
                @animation(frames: leave, track: "leave", duration: 1s, phase: .exit) {}
        }
    }
}"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let rows = store.path("rows");
        let one = UiValue::List([UiValue::I64(1)].into());
        assert!(store.set(rows, one.clone()));
        let material_id = MaterialId(17);
        let binding = material_binding(&mut store, "ink", material_id);
        let mut mount = app
            .compile(&[])
            .unwrap()
            .mount_with_admission(
                &mut tree,
                &mut store,
                "App",
                MountOptions::default().with_materials(vec![binding]),
            )
            .unwrap();
        let root = mount.root();
        let list = mount.named_node("list").unwrap();
        let row = tree.children(list)[0];
        assert_eq!(material_draws(&mut tree, root), [(material_id, [2.0, 1.0])]);
        assert!(store.set(rows, UiValue::List([].into())));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.is_exiting_snapshot(row));
        assert!(tree.tick_animations(0.25));
        let path = store.find_path("ink").unwrap();
        assert!(store.set(path, 0.into()));
        assert!(store.set(rows, one));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(list), [row]);
        assert!(!tree.is_exiting_snapshot(row));
        assert_eq!(tree.kind(row), Some(&NodeKind::Box));
        assert!(material_draws(&mut tree, root).is_empty());
    }
}
