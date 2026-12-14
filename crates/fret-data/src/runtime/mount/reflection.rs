//! Host ABI reflection using verified tables and ROM declaration records.

use std::collections::{BTreeMap, BTreeSet};

use fret_loader::{
    ActionDesc, BUILTIN_TYPE_LIMIT, BundleRole, ENTRY_PORT_FLAG_REQUIRED,
    EXTERN_FLAG_CONTAINS_SECRET, EXTERN_FLAG_IS_OUTER_SECRET, EXTERN_FLAG_READONLY, EntryPortDesc,
    EntryPortKind, ExternSlotDesc, NULLABLE_TYPE_BIT, OP_LOAD_PARAM, blake3_64,
    is_valid_builtin_base,
};
use smol_str::SmolStr;

use super::{
    BundleError, BundleMountOptions, FretBundle, MountedBundle, Templates, events::RecordFields,
    extern_declarations, rom, vm,
};
use crate::{UiValue, runtime::EntryParameterError};

/// A host extern declaration and its exact bundle-local type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleExtern<'a> {
    /// Host key hash, storage layout, and access and privacy flags.
    pub descriptor: ExternSlotDesc,
    /// Host key stored on the ROM declaration.
    pub name: &'a str,
    /// Exact type ID, including nullability and secret wrappers.
    pub type_id: u16,
}

impl BundleExtern<'_> {
    /// Whether the declaration grants only read access.
    pub fn is_read_only(&self) -> bool {
        self.descriptor.flags & EXTERN_FLAG_READONLY != 0
    }

    /// Whether this slot or any of its fields contains secret data.
    pub fn is_secret(&self) -> bool {
        self.descriptor.flags & (EXTERN_FLAG_IS_OUTER_SECRET | EXTERN_FLAG_CONTAINS_SECRET) != 0
    }

    /// Whether a public host binding can receive authored writeback.
    pub fn allows_writeback(&self) -> bool {
        self.descriptor.flags == 0
    }
}

/// A host action from the verified ABI table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleAction<'a> {
    /// Host key hash, dispatch ID, and payload layout and privacy flags.
    pub descriptor: ActionDesc,
    /// Host key if a unique matching spelling is present in the string table.
    pub name: Option<&'a str>,
    /// Payload type when available. The binary ABI hash can identify built-in types.
    /// Unit actions have no payload type.
    pub payload_type: Option<u16>,
}

/// An entry port and the additional information available from its ROM declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleEntryPort<'a> {
    /// Port kind, ID, type layout hash, and required and inout flags.
    pub descriptor: EntryPortDesc,
    /// Port name, if present in the entry's declaration.
    pub name: Option<&'a str>,
    /// Exact declared type ID when the ABI hash or an explicit ROM declaration proves it.
    pub type_id: Option<u16>,
    /// Event's encoded fields in payload order, with names for named fields.
    pub event_fields: Vec<(Option<&'a str>, u16)>,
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

    fn reflect_externs(&self, rom: &Templates) -> Result<Vec<BundleExtern<'_>>, BundleError> {
        let bus = self.host_bus().ok_or(rom::INVALID)?;
        let declarations = extern_declarations(self, rom)?;
        (0..bus.header.extern_count as usize)
            .map(|index| {
                let descriptor = bus.extern_slot(index).ok_or(rom::INVALID)?;
                let id = u16::try_from(descriptor.slot_id).map_err(|_| rom::INVALID)?;
                let &(name, type_id) = declarations
                    .get(&id)
                    .filter(|(name, _)| blake3_64(name.as_bytes()) == descriptor.key_hash)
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
            .filter_map(|index| Some((bus.action(index)?.key_hash, None)))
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
                        .get(&descriptor.key_hash)
                        .copied()
                        .flatten()
                        .filter(|_| !ambiguous.contains(&descriptor.key_hash)),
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
            .find_map(|index| bus.action(index).filter(|action| action.key_hash == hash))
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
            if port.comp_name_hash == requested {
                direct.push(port);
            } else if aliases.contains(&port.comp_name_hash)
                && aliased
                    .first()
                    .is_none_or(|first: &EntryPortDesc| first.comp_name_hash == port.comp_name_hash)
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
        let names: BTreeSet<_> = parameters.iter().map(|&(_, name, _, _)| name).collect();
        let mut supplied = BTreeMap::new();
        for (name, value) in options.parameters {
            if !names.contains(name) {
                return Err(error(name, EntryParameterError::Unknown));
            }
            if supplied.insert(*name, value).is_some() {
                return Err(error(name, EntryParameterError::Duplicate));
            }
        }

        let ports: BTreeMap<_, _> = self
            .entry_descriptors(owner, entry)?
            .into_iter()
            .filter(|port| port.port_kind == EntryPortKind::CompParam)
            .map(|port| (port.port_name_hash, port))
            .collect();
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
                    || port.is_some_and(|port| port.flags & ENTRY_PORT_FLAG_REQUIRED != 0);
                if required && !options.allow_incomplete_parameters {
                    return Err(error(name, EntryParameterError::MissingRequired));
                }
                continue;
            };
            let hash = port.map(|port| port.type_layout_hash);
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
                .entry(external.descriptor.type_layout_hash)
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
            |name: &str, port: EntryPortDesc| blake3_64(name.as_bytes()) == port.port_name_hash;
        let parameters = super::build::parameters(self, owner)?;
        let parameter_types = self.parameter_source_types(owner);
        let extern_types = self.reflect_extern_types(rom)?;
        let mut output = Vec::new();
        for descriptor in self.entry_descriptors(owner, entry)? {
            let mut port = BundleEntryPort {
                descriptor,
                name: None,
                type_id: builtin_type(descriptor.type_layout_hash).or_else(|| {
                    // A default value or output expression may be narrower than the port.
                    // Only an equal ABI layout identifies a nominal declaration here.
                    (descriptor.port_kind != EntryPortKind::Event)
                        .then(|| {
                            extern_types
                                .get(&descriptor.type_layout_hash)
                                .copied()
                                .flatten()
                        })
                        .flatten()
                }),
                event_fields: Vec::new(),
            };
            if descriptor.port_kind == EntryPortKind::CompParam {
                if let Some(&(slot, name, _, _)) = parameters
                    .iter()
                    .find(|&&(_, name, _, _)| matches(name, descriptor))
                {
                    port.name = Some(name);
                    port.type_id = builtin_type(descriptor.type_layout_hash)
                        .or_else(|| parameter_types.get(&slot).copied().flatten())
                        .or(port.type_id);
                }
            } else {
                for (_, record) in owner
                    .children(0)
                    .filter(|(_, body)| body.tag == rom::COMPONENT_BODY)
                    .flat_map(|(body, _)| owner.children(body))
                {
                    match (descriptor.port_kind, record.tag) {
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
        self.entry.allow_incomplete_parameters
    }

    /// The current verified image, including its descriptor and type tables.
    pub fn bundle(&self) -> &FretBundle {
        &self.bundle
    }

    /// Name of the mounted entry.
    pub fn entry_name(&self) -> &str {
        &self.entry.name
    }

    /// The App's host ABI fingerprint.
    pub fn host_schema_hash(&self) -> [u8; 16] {
        self.bundle.header().binding_hash
    }

    /// All declared externs, regardless of whether the host bound their paths.
    pub fn externs(&self) -> Result<Vec<BundleExtern<'_>>, BundleError> {
        self.bundle.reflect_externs(&self.rom)
    }

    /// All declared actions, regardless of whether the host registered them.
    pub fn actions(&self) -> Vec<BundleAction<'_>> {
        let mut actions = self.bundle.actions();
        for action in &mut actions {
            if action.name.is_none() {
                action.name = self.bus.action_keys.keys().find_map(|key| {
                    (blake3_64(key.as_bytes()) == action.descriptor.key_hash)
                        .then_some(key.as_str())
                });
            }
        }
        actions
    }

    /// Names and type information for the mounted entry's port descriptors.
    pub fn reflected_entry_ports(&self) -> Result<Vec<BundleEntryPort<'_>>, BundleError> {
        self.bundle.reflect_ports(&self.rom, self.entry_name())
    }
}

fn action_type(action: ActionDesc) -> Option<u16> {
    (action.flags == 0)
        .then(|| builtin_type(action.payload_layout_hash))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_admission_checks_reflected_nominal_record_fields() -> Result<(), BundleError> {
        let image = include_bytes!("../../../tests/binary/fixtures/entry_parameters.fretb");
        let bundle = FretBundle::from_fretb(image, &Default::default())?;
        let rom = Templates::read(&bundle)?;
        let owner = rom.entry(&bundle, "Main").ok_or(rom::INVALID)?;
        let type_id = bundle
            .entry_ports("Main")?
            .into_iter()
            .find(|port| port.name == Some("detail"))
            .and_then(|port| port.type_id)
            .ok_or(rom::INVALID)?;
        let fields = BTreeMap::from([(type_id & !NULLABLE_TYPE_BIT, vec!["count".into()])]);
        let check = |value| {
            bundle.check_entry_parameters(
                &rom,
                owner,
                "Main",
                BundleMountOptions {
                    parameters: &[("detail", value)],
                    allow_incomplete_parameters: true,
                    ..Default::default()
                },
                &fields,
            )
        };
        let record =
            |name: &str, value: UiValue| UiValue::from(BTreeMap::from([(name.into(), value)]));
        assert!(check(UiValue::Null).is_ok());
        assert!(check(record("count", UiValue::I64(17))).is_ok());
        for value in [record("count", "17".into()), record("wrong", 17.into())] {
            assert!(matches!(check(value), Err(BundleError::EntryParameter {
                parameter, issue: EntryParameterError::TypeMismatch, ..
            }) if parameter == "detail"));
        }
        Ok(())
    }
}
