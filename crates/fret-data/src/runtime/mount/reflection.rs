//! Host ABI reflection using verified tables and ROM declaration records.

use std::collections::{BTreeMap, BTreeSet};

use fret_loader::{
    ActionDesc, BUILTIN_TYPE_LIMIT, BundleRole, ENTRY_PORT_FLAG_REQUIRED, EXTERN_FLAG_READONLY,
    EntryPortDesc, EntryPortKind, ExternSlotDesc, NULLABLE_TYPE_BIT, OP_LOAD_PARAM, blake3_64,
    is_valid_builtin_base,
};
use smol_str::SmolStr;

use super::{
    BundleError, BundleMountOptions, FretBundle, MountedBundle, Templates, events::RecordFields,
    extern_declarations, owner_error, rom, vm,
};
use crate::{DataStore, UiValue, patch::VirtualAdapters, runtime::EntryParameterError};

/// A host extern declaration and its exact bundle-local type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleExtern<'a> {
    pub(crate) descriptor: ExternSlotDesc,
    pub(crate) name: &'a str,
    pub(crate) type_id: u16,
}

impl<'a> BundleExtern<'a> {
    /// Associates an extern descriptor with its host name and exact type ID.
    pub const fn new(descriptor: ExternSlotDesc, name: &'a str, type_id: u16) -> Self {
        Self {
            descriptor,
            name,
            type_id,
        }
    }

    crate::macros::accessors! {
        /// Host key hash, storage layout, and access flags.
        pub [const] fn descriptor(&self) -> ExternSlotDesc = self.descriptor;
        /// Host key stored on the ROM declaration.
        pub [const] fn name(&self) -> &'a str = self.name;
        /// Exact type ID, including nullability.
        pub [const] fn type_id(&self) -> u16 = self.type_id;
    }

    crate::macros::refinements! {
        [const] fn with_type_id(type_id: u16);
    }
}

impl BundleExtern<'_> {
    /// Whether the declaration grants only read access.
    pub fn is_read_only(&self) -> bool {
        self.descriptor.flags() & EXTERN_FLAG_READONLY != 0
    }

    /// Whether a host binding can receive authored writeback.
    pub fn allows_writeback(&self) -> bool {
        self.descriptor.flags() == 0
    }
}

/// A referenced host key that has no initialized value in the supplied store or adapter map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnseededExtern<'a> {
    declaration: BundleExtern<'a>,
    virtual_adapter: bool,
}

impl<'a> UnseededExtern<'a> {
    /// Host key, including its authored namespace.
    pub fn name(&self) -> &'a str {
        self.declaration.name
    }
    /// Exact bundle-local ABI type, including the nullability bit.
    pub fn type_id(&self) -> u16 {
        self.declaration.type_id
    }
    /// Whether an explicit null is a legal seed.
    pub fn is_nullable(&self) -> bool {
        self.type_id() & NULLABLE_TYPE_BIT != 0
    }
    /// Whether the ABI requires a non-null value.
    pub fn is_required(&self) -> bool {
        !self.is_nullable()
    }
    /// Whether this extern is a `@virtual` adapter seeded through [`VirtualAdapters`].
    pub fn is_virtual_adapter(&self) -> bool {
        self.virtual_adapter
    }
    /// Full declaration, including layout hash and access flags.
    pub fn declaration(&self) -> BundleExtern<'a> {
        self.declaration
    }
}

/// A host action from the verified ABI table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleAction<'a> {
    pub(crate) descriptor: ActionDesc,
    pub(crate) name: Option<&'a str>,
    pub(crate) payload_type: Option<u16>,
}

impl<'a> BundleAction<'a> {
    /// Reflects an action descriptor with its optional host name and payload type.
    pub const fn new(
        descriptor: ActionDesc,
        name: Option<&'a str>,
        payload_type: Option<u16>,
    ) -> Self {
        Self {
            descriptor,
            name,
            payload_type,
        }
    }

    crate::macros::accessors! {
        /// Host key hash, dispatch ID, and payload layout hash.
        pub [const] fn descriptor(&self) -> ActionDesc = self.descriptor;
        /// Host key if a unique matching spelling is present in the string table.
        pub [const] fn name(&self) -> Option<&'a str> = self.name;
        /// Payload type when available. The binary ABI hash can identify built-in types.
        /// Unit actions have no payload type.
        pub [const] fn payload_type(&self) -> Option<u16> = self.payload_type;
    }

    crate::macros::refinements! {
        [const] fn with_payload_type(payload_type: Option<u16>);
    }
}

/// An entry port and the additional information available from its ROM declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleEntryPort<'a> {
    pub(crate) descriptor: EntryPortDesc,
    pub(crate) name: Option<&'a str>,
    pub(crate) type_id: Option<u16>,
    pub(crate) event_fields: Vec<(Option<&'a str>, u16)>,
}

impl<'a> BundleEntryPort<'a> {
    /// Reflects an entry port before adding any event fields.
    pub const fn new(
        descriptor: EntryPortDesc,
        name: Option<&'a str>,
        type_id: Option<u16>,
    ) -> Self {
        Self {
            descriptor,
            name,
            type_id,
            event_fields: Vec::new(),
        }
    }

    crate::macros::accessors! {
        /// Port kind, ID, type layout hash, and required and inout flags.
        pub [const] fn descriptor(&self) -> EntryPortDesc = self.descriptor;
        /// Port name, if present in the entry's declaration.
        pub [const] fn name(&self) -> Option<&'a str> = self.name;
        /// Exact declared type ID when the ABI hash or an explicit ROM declaration proves it.
        pub [const] fn type_id(&self) -> Option<u16> = self.type_id;
        /// Event's encoded fields in payload order, with names for named fields.
        pub [const] fn event_fields(&self) -> &[(Option<&'a str>, u16)] = self.event_fields.as_slice();
        /// Takes ownership of the event fields.
        pub fn into_event_fields(self) -> Vec<(Option<&'a str>, u16)> = self.event_fields;
    }

    crate::macros::refinements! {
        fn with_event_fields(event_fields: Vec<(Option<&'a str>, u16)>);
    }
}

impl FretBundle {
    /// Host schema fingerprint of an App. Mods use their header hash for the target package ID.
    pub fn host_schema_hash(&self) -> Option<[u8; 16]> {
        let header = self.header();
        (header.role == BundleRole::App).then_some(header.binding_hash)
    }

    /// Raw entry names from TemplateRom, including exported aliases and internal row entries.
    /// [`crate::patch::CompiledModule::entry_template_names`] applies row-entry visibility metadata.
    pub fn entry_names(&self) -> Result<Vec<SmolStr>, BundleError> {
        Ok(self.entries()?.into_keys().collect())
    }

    /// All extern descriptors and corresponding ROM declarations in ABI table order.
    pub fn externs(&self) -> Result<Vec<BundleExtern<'_>>, BundleError> {
        self.reflect_externs(&Templates::read(self)?)
    }

    /// Checks the static template closure of one entry, including conditional children.
    /// This opt-in diagnostic does not intern keys or check mount permissions.
    /// Virtual adapter externs are checked against [`VirtualAdapters`]; use
    /// [`Self::unseeded_externs_with_adapters`] pre-mount when registering adapters.
    pub fn unseeded_externs(
        &self,
        entry: &str,
        store: &DataStore,
    ) -> Result<Vec<UnseededExtern<'_>>, BundleError> {
        self.check_seeds(&Templates::read(self)?, entry, store, None)
    }

    /// Checks the static template closure of one entry against both `store` and `virtual_adapters`.
    pub fn unseeded_externs_with_adapters(
        &self,
        entry: &str,
        store: &DataStore,
        virtual_adapters: &VirtualAdapters,
    ) -> Result<Vec<UnseededExtern<'_>>, BundleError> {
        self.check_seeds(
            &Templates::read(self)?,
            entry,
            store,
            Some(virtual_adapters),
        )
    }

    fn check_seeds(
        &self,
        rom: &Templates,
        entry: &str,
        store: &DataStore,
        virtual_adapters: Option<&VirtualAdapters>,
    ) -> Result<Vec<UnseededExtern<'_>>, BundleError> {
        let mut global_state_owners = BTreeMap::new();
        let mut virtual_adapter_slots = BTreeSet::new();
        for &id in &rom.globals {
            let owner = rom.owners.get(&id).ok_or(rom::INVALID)?;
            let Some(record) = owner.records.first() else {
                continue;
            };
            match record.tag {
                rom::STATE | rom::COMPUTED => {
                    for binding in owner.refs(record) {
                        if let Some(slot) = binding.slot {
                            global_state_owners.insert(slot, id);
                        }
                    }
                }
                rom::EXTERN => {
                    for binding in owner.refs(record) {
                        if self.string(binding.name) == Some("virtual_adapter")
                            && let Some(slot) = binding.slot
                        {
                            virtual_adapter_slots.insert(u32::from(slot));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut pending = vec![rom.entry(self, entry).ok_or(rom::INVALID)?.id];
        let mut seen = BTreeSet::new();
        let mut slots = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let owner = rom.owners.get(&id).ok_or(rom::INVALID)?;
            for record in &owner.records {
                if record.tag == rom::NODE && record.flags & rom::NODE_COMPONENT != 0 {
                    let child = *owner.payload(record).first().ok_or(rom::INVALID)?;
                    pending.push(u16::try_from(child).map_err(|_| rom::INVALID)?);
                }
            }
            for binding in &owner.bindings {
                for source in self.dag(binding.dag).ok_or(rom::INVALID)?.sources() {
                    match source.opcode {
                        fret_loader::OP_LOAD_EXTERN => {
                            slots.insert(u32::from(source.a));
                        }
                        fret_loader::OP_LOAD_STATE => {
                            pending.extend(global_state_owners.get(&source.a).copied());
                        }
                        fret_loader::OP_LOAD_CONTEXT => {}
                        _ => {}
                    }
                }
            }
        }
        let mut missing: Vec<_> = self
            .reflect_externs(rom)?
            .into_iter()
            .filter_map(|external| {
                if !slots.contains(&external.descriptor.slot_id()) {
                    return None;
                }
                let virtual_adapter =
                    virtual_adapter_slots.contains(&external.descriptor.slot_id());
                let seeded = if virtual_adapter {
                    virtual_adapters.is_some_and(|adapters| adapters.get(external.name).is_some())
                } else {
                    store
                        .find_path(external.name)
                        .is_some_and(|path| store.is_initialized(path))
                };
                (!seeded).then_some(UnseededExtern {
                    declaration: external,
                    virtual_adapter,
                })
            })
            .collect();
        missing.sort_unstable_by_key(UnseededExtern::name);
        Ok(missing)
    }

    fn reflect_externs(&self, rom: &Templates) -> Result<Vec<BundleExtern<'_>>, BundleError> {
        let bus = self.host_bus().ok_or(rom::INVALID)?;
        let declarations = extern_declarations(self, rom)?;
        (0..bus.header.extern_count as usize)
            .map(|index| {
                let descriptor = bus.extern_slot(index).ok_or(rom::INVALID)?;
                let id = u16::try_from(descriptor.slot_id()).map_err(|_| rom::INVALID)?;
                let &(name, type_id) = declarations
                    .get(&id)
                    .filter(|(name, _)| blake3_64(name.as_bytes()) == descriptor.key_hash())
                    .ok_or(rom::INVALID)?;
                Ok(BundleExtern {
                    descriptor,
                    name,
                    type_id,
                })
            })
            .collect()
    }

    /// All host action descriptors, with any matching spellings in the verified image.
    pub fn actions(&self) -> Vec<BundleAction<'_>> {
        let Some(bus) = self.host_bus() else {
            return Vec::new();
        };
        if bus.header.action_count == 0 {
            return Vec::new();
        }
        let mut names: BTreeMap<_, _> = (0..bus.header.action_count as usize)
            .filter_map(|index| Some((bus.action(index)?.key_hash(), None)))
            .collect();
        let mut ambiguous = BTreeSet::new();
        for name in (0..self.symbol_count()).filter_map(|index| self.string(index)) {
            let hash = blake3_64(name.as_bytes());
            if let Some(previous) = names.get_mut(&hash)
                && previous.replace(name).is_some_and(|before| before != name)
            {
                ambiguous.insert(hash);
            }
        }
        (0..bus.header.action_count as usize)
            .filter_map(|index| {
                let descriptor = bus.action(index)?;
                Some(BundleAction {
                    name: names
                        .get(&descriptor.key_hash())
                        .copied()
                        .flatten()
                        .filter(|_| !ambiguous.contains(&descriptor.key_hash())),
                    payload_type: action_type(descriptor),
                    descriptor,
                })
            })
            .collect()
    }

    /// Looks up a host action by its key. The spelling is matched against the ABI hash.
    pub fn action_descriptor(&self, key: &str) -> Option<ActionDesc> {
        let bus = self.host_bus()?;
        let hash = blake3_64(key.as_bytes());
        (0..bus.header.action_count as usize)
            .find_map(|index| bus.action(index).filter(|action| action.key_hash() == hash))
    }

    /// Returns the built-in payload type of an action when it can be recovered from the ABI hash.
    pub fn action_type(&self, key: &str) -> Option<u16> {
        action_type(self.action_descriptor(key)?)
    }

    /// Describes the exported ports of a named entry, including event field types.
    pub fn entry_ports(&self, entry: &str) -> Result<Vec<BundleEntryPort<'_>>, BundleError> {
        self.reflect_ports(&Templates::read(self)?, entry)
    }

    pub(super) fn entry_descriptors(
        &self,
        owner: &rom::Owner,
        entry: &str,
    ) -> Result<Vec<EntryPortDesc>, BundleError> {
        let bus = self.host_bus().ok_or(rom::INVALID)?;
        let requested = blake3_64(entry.as_bytes());
        let root = owner.records.first().ok_or(rom::INVALID)?;
        let aliases: BTreeSet<_> = owner
            .payload(root)
            .iter()
            .filter_map(|&id| self.string(id))
            .map(|name| blake3_64(name.as_bytes()))
            .collect();
        let (mut direct, mut aliased) = (Vec::new(), Vec::new());
        for index in 0..bus.header.entry_port_count as usize {
            let port = bus.entry_port(index).ok_or(rom::INVALID)?;
            if port.comp_name_hash() == requested {
                direct.push(port);
            } else if aliases.contains(&port.comp_name_hash())
                && aliased.first().is_none_or(|first: &EntryPortDesc| {
                    first.comp_name_hash() == port.comp_name_hash()
                })
            {
                aliased.push(port);
            }
        }
        Ok(if direct.is_empty() { aliased } else { direct })
    }

    fn parameter_source_types(&self, owner: &rom::Owner) -> BTreeMap<u16, Option<u16>> {
        let mut types = BTreeMap::new();
        for dag in owner
            .bindings
            .iter()
            .filter_map(|binding| self.dag(binding.dag))
        {
            for source in dag
                .sources()
                .filter(|source| source.opcode == OP_LOAD_PARAM)
            {
                let known = types.entry(source.a).or_insert(Some(source.ty));
                if *known != Some(source.ty) {
                    *known = None;
                }
            }
        }
        types
    }

    pub(super) fn check_entry_parameters(
        &self,
        rom: &Templates,
        owner: &rom::Owner,
        entry: &str,
        options: BundleMountOptions<'_>,
        record_fields: &BTreeMap<u16, Vec<SmolStr>>,
    ) -> Result<(), BundleError> {
        let parameters = super::build::parameters(self, owner)?;
        if parameters.is_empty() && options.parameters.is_empty() {
            return Ok(());
        }
        let error = |name: &str, issue| BundleError::EntryParameter {
            entry: entry.into(),
            parameter: name.into(),
            issue,
        };
        let names: BTreeSet<_> =
            crate::collect_btree_set(parameters.iter().map(|&(_, name, _, _)| name));
        let mut supplied = BTreeMap::new();
        for (name, value) in options.parameters {
            if !names.contains(name) {
                return Err(error(name, EntryParameterError::Unknown));
            }
            if supplied.insert(*name, value).is_some() {
                return Err(error(name, EntryParameterError::Duplicate));
            }
        }

        let ports: BTreeMap<_, _> = crate::collect_btree_map(
            self.entry_descriptors(owner, entry)?
                .into_iter()
                .filter(|port| port.port_kind() == EntryPortKind::CompParam)
                .map(|port| (port.port_name_hash(), port)),
        );
        let types = if supplied.is_empty() {
            BTreeMap::new()
        } else {
            self.parameter_source_types(owner)
        };
        let fields = RecordFields(record_fields);
        let mut extern_types = None;
        for (slot, name, default, mode) in parameters {
            let port = ports.get(&blake3_64(name.as_bytes()));
            let Some(value) = supplied.get(name) else {
                let required = mode == 2
                    || (mode == 0 && default.is_none())
                    || port.is_some_and(|port| port.flags() & ENTRY_PORT_FLAG_REQUIRED != 0);
                if required && !options.allow_incomplete_parameters {
                    return Err(error(name, EntryParameterError::MissingRequired));
                }
                continue;
            };
            let hash = port.map(|port| port.type_layout_hash());
            let ty = if let Some(ty) = hash
                .and_then(builtin_type)
                .or_else(|| types.get(&slot).copied().flatten())
            {
                Some(ty)
            } else if let Some(hash) = hash {
                if extern_types.is_none() {
                    extern_types = Some(self.reflect_extern_types(rom)?);
                }
                extern_types
                    .as_ref()
                    .and_then(|types| types.get(&hash).copied().flatten())
            } else {
                None
            };
            match ty {
                Some(ty) if !vm::accepts_ui(self, &fields, ty, value) => {
                    return Err(error(name, EntryParameterError::TypeMismatch));
                }
                None if matches!(value, UiValue::Null) => {
                    return Err(error(name, EntryParameterError::UnverifiedNull));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn reflect_extern_types(
        &self,
        rom: &Templates,
    ) -> Result<BTreeMap<u64, Option<u16>>, BundleError> {
        let mut types = BTreeMap::new();
        for external in self.reflect_externs(rom)? {
            let ty = types
                .entry(external.descriptor.type_layout_hash())
                .or_insert(Some(external.type_id));
            if *ty != Some(external.type_id) {
                *ty = None;
            }
        }
        Ok(types)
    }

    fn reflect_ports(
        &self,
        rom: &Templates,
        entry: &str,
    ) -> Result<Vec<BundleEntryPort<'_>>, BundleError> {
        let owner = rom
            .entry(self, entry)
            .ok_or_else(|| super::mount_error("E408", "entry component is missing"))?;
        let matches =
            |name: &str, port: EntryPortDesc| blake3_64(name.as_bytes()) == port.port_name_hash();
        let parameters = super::build::parameters(self, owner)?;
        let parameter_types = self.parameter_source_types(owner);
        let extern_types = self.reflect_extern_types(rom)?;
        let mut output = Vec::new();
        for descriptor in self.entry_descriptors(owner, entry)? {
            let mut port = BundleEntryPort {
                descriptor,
                name: None,
                type_id: builtin_type(descriptor.type_layout_hash()).or_else(|| {
                    // A default value or output expression may be narrower than the port.
                    // Only an equal ABI layout identifies a nominal declaration here.
                    (descriptor.port_kind() != EntryPortKind::Event)
                        .then(|| {
                            extern_types
                                .get(&descriptor.type_layout_hash())
                                .copied()
                                .flatten()
                        })
                        .flatten()
                }),
                event_fields: Vec::new(),
            };
            if descriptor.port_kind() == EntryPortKind::CompParam {
                if let Some(&(slot, name, _, _)) = parameters
                    .iter()
                    .find(|&&(_, name, _, _)| matches(name, descriptor))
                {
                    port.name = Some(name);
                    port.type_id = builtin_type(descriptor.type_layout_hash())
                        .or_else(|| parameter_types.get(&slot).copied().flatten())
                        .or(port.type_id);
                }
            } else {
                for (_, record) in owner
                    .children(0)
                    .filter(|(_, body)| body.tag == rom::COMPONENT_BODY)
                    .flat_map(|(body, _)| owner.children(body))
                {
                    match (descriptor.port_kind(), record.tag) {
                        (EntryPortKind::Out, rom::OUT) => {
                            if let Some(name) = owner.refs(record).find_map(|binding| {
                                let name = self.string(binding.name)?;
                                matches(name, descriptor).then_some(name)
                            }) {
                                port.name = Some(name);
                                break;
                            }
                        }
                        (EntryPortKind::Event, rom::EVENT) => {
                            let Some(name) = self
                                .string(record.symbol)
                                .filter(|name| matches(name, descriptor))
                            else {
                                continue;
                            };
                            port.name = Some(name);
                            let (fields, remainder) = owner.payload(record).as_chunks::<2>();
                            if !remainder.is_empty() {
                                return Err(rom::INVALID.into());
                            }
                            for &[name, ty] in fields {
                                let ty = u16::try_from(ty).map_err(|_| rom::INVALID)?;
                                port.event_fields.push((self.string(name), ty));
                            }
                            if let [(None, ty)] = port.event_fields.as_slice() {
                                port.type_id = Some(*ty);
                            }
                            break;
                        }
                        _ => {}
                    }
                }
            }
            output.push(port);
        }
        Ok(output)
    }
}

impl MountedBundle {
    pub(crate) fn allows_incomplete_parameters(&self) -> bool {
        self.host.inputs.entry.allow_incomplete_parameters
    }

    /// The current verified image, including its descriptor and type tables.
    pub fn bundle(&self) -> &FretBundle {
        &self.bundle.program
    }

    /// Name of the mounted entry.
    pub fn entry_name(&self) -> &str {
        &self.host.inputs.entry.name
    }

    /// The App's host ABI fingerprint.
    pub fn host_schema_hash(&self) -> [u8; 16] {
        self.bundle.program.header().binding_hash
    }

    /// Reports missing seeds in the mounted entry's static template closure, sorted by key.
    /// Call explicitly at validation time. Frame ticks never perform this walk.
    pub fn unseeded_externs(
        &self,
        store: &DataStore,
    ) -> Result<Vec<UnseededExtern<'_>>, BundleError> {
        if self.host.store != store.id() {
            return Err(owner_error());
        }
        self.bundle.program.check_seeds(
            &self.bundle.rom,
            self.entry_name(),
            store,
            Some(&self.host.virtual_adapters),
        )
    }

    /// All declared externs, regardless of whether the host bound their paths.
    pub fn externs(&self) -> Result<Vec<BundleExtern<'_>>, BundleError> {
        self.bundle.program.reflect_externs(&self.bundle.rom)
    }

    /// All declared actions, regardless of whether the host registered them.
    pub fn actions(&self) -> Vec<BundleAction<'_>> {
        let mut actions = self.bundle.program.actions();
        for action in &mut actions {
            if action.name.is_none() {
                action.name = self.bundle.bus.action_keys.keys().find_map(|key| {
                    (blake3_64(key.as_bytes()) == action.descriptor.key_hash())
                        .then_some(key.as_str())
                });
            }
        }
        actions
    }

    /// Names and type information for the mounted entry's port descriptors.
    pub fn reflected_entry_ports(&self) -> Result<Vec<BundleEntryPort<'_>>, BundleError> {
        self.bundle
            .program
            .reflect_ports(&self.bundle.rom, self.entry_name())
    }
}

fn action_type(action: ActionDesc) -> Option<u16> {
    (action.flags() == 0)
        .then(|| builtin_type(action.payload_layout_hash()))
        .flatten()
}

fn builtin_type(layout_hash: u64) -> Option<u16> {
    // Built-ins hash their nullability byte followed by the little-endian base ID.
    // Nominal hashes also include authored names and cannot be inverted from the type table.
    if layout_hash == 0 {
        return None;
    }
    [false, true].into_iter().find_map(|nullable| {
        (0..BUILTIN_TYPE_LIMIT)
            .filter(|&ty| is_valid_builtin_base(ty))
            .find_map(|base| {
                let [lo, hi] = base.to_le_bytes();
                (blake3_64(&[u8::from(nullable), lo, hi]) == layout_hash)
                    .then_some(base | if nullable { NULLABLE_TYPE_BIT } else { 0 })
            })
    })
}
