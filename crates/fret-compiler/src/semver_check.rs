//! Host ABI and Mod compatibility diagnostics for `fret semver-check`.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    marker::PhantomData,
};

use fret_loader::{
    NominalTypeKind, SLOT_TYPE_TAG_DISCRETE_ENUM, TY_NUMBER_ID, TY_RATIO_ID, is_valid_builtin_base,
};
use serde::{Deserialize, Serialize};

use crate::{
    MaterialAbi, PublicInterfaceModel,
    diagnostics::{CompilerDiagnostic, ResolvedLintConfig},
    typecheck::types::{Ty, Types, base, optional},
};

type EntryAliases = BTreeMap<String, BTreeMap<String, bool>>;
type EntryFacades = BTreeMap<String, EntryAliases>;

/// Concrete host input types, with nullable edges and shared, snapshot-local definitions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryParameterTypes {
    #[serde(with = "pair_entries")]
    roots: BTreeMap<(String, String), Ty>,
    shapes: BTreeMap<Ty, InputShape>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct InputShape {
    kind: u8,
    // Hosts can supply positional fields and numeric enum discriminants.
    // A unit variant has no payload, even when its wire slot has a placeholder type.
    members: Vec<(String, Option<Ty>)>,
}

impl InputShape {
    // Mirrors the VM's UiValue::Vec2/3/4 admission rule. Making a lane nullable
    // widens positional lists but loses the packed vector representation.
    fn accepts_vector(&self) -> bool {
        self.kind == NominalTypeKind::Struct as u8
            && (2..=4).contains(&self.members.len())
            && self.members.iter().all(|(_, ty)| *ty == Some(TY_NUMBER_ID))
    }
}

impl EntryParameterTypes {
    pub(crate) fn record(&mut self, key: (String, String), ty: Ty, types: &Types) {
        self.roots.insert(key, ty);
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            let Some(shape) = types.get(ty) else { continue };
            self.shapes.entry(base(ty)).or_insert_with(|| InputShape {
                kind: shape.kind as u8,
                members: shape
                    .members
                    .iter()
                    .enumerate()
                    .map(|(index, (name, ty))| {
                        let unit = u16::try_from(index).is_ok_and(|i| shape.units.contains(&i));
                        if !unit {
                            pending.push(*ty);
                        }
                        (name.clone(), (!unit).then_some(*ty))
                    })
                    .collect(),
            });
        }
    }

    // Check inclusion of old UiValue inputs. Only built-in IDs are stable across
    // compilations. Visiting pairs also bounds shared and recursive list graphs.
    fn accepts_previous(&self, old: &Self, key: &(String, String)) -> Option<bool> {
        let mut pending = vec![(*old.roots.get(key)?, *self.roots.get(key)?)];
        let mut seen = BTreeSet::new();
        while let Some((before, after)) = pending.pop() {
            if optional(before) && !optional(after) {
                return Some(false);
            }
            let pair = (base(before), base(after));
            if !seen.insert(pair) {
                continue;
            }
            if is_valid_builtin_base(pair.0) || is_valid_builtin_base(pair.1) {
                if pair.0 != pair.1 && pair != (TY_RATIO_ID, TY_NUMBER_ID) {
                    return Some(false);
                }
                continue;
            }
            let a = old.shapes.get(&pair.0)?;
            let b = self.shapes.get(&pair.1)?;
            if a.kind != b.kind
                || (a.accepts_vector() && !b.accepts_vector())
                || a.members.len() > b.members.len()
                || (a.kind != NominalTypeKind::Enum as u8 && a.members.len() != b.members.len())
            {
                return Some(false);
            }
            for ((name, left), (next, right)) in a.members.iter().zip(&b.members) {
                if name != next {
                    return Some(false);
                }
                match (left, right) {
                    (Some(left), Some(right)) => pending.push((*left, *right)),
                    (None, None) => {}
                    _ => return Some(false),
                }
            }
        }
        Some(true)
    }
}

/// Host-to-Mod and host FFI contracts recorded by an App build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AbiSnapshot {
    /// Canonical hash of the five `HostBusBindings` tables.
    pub host_schema_hash: [u8; 16],
    /// Presentation hash from the App bundle header.
    pub presentation_hash: [u8; 16],
    /// Capability masks keyed by `(component name, part name)`.
    #[serde(with = "pair_entries")]
    pub export_parts: BTreeMap<(String, String), u8>,
    /// ABI descriptors keyed by canonical schema name and slot path.
    #[serde(deserialize_with = "deserialize_unique_map")]
    pub exported_tokens: BTreeMap<String, ExportedTokenAbi>,
    /// Public mountable names. Earlier snapshots did not record the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_entries: Option<BTreeSet<String>>,
    /// Requiredness of public entry inputs, indexed by mount and parameter name when recorded.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "pair_entries::serialize_optional",
        deserialize_with = "pair_entries::deserialize_optional"
    )]
    pub entry_parameters: Option<BTreeMap<(String, String), bool>>,
    /// Accepted host input shapes for public mounts. Earlier snapshots only recorded requiredness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_parameter_types: Option<EntryParameterTypes>,
    /// Component aliases by explicit manifest export path. Absent when expansion exceeds budget.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_entry_facades"
    )]
    pub entry_facades: Option<EntryFacades>,
    /// Component aliases from the App entry file when it differs from the explicit root export.
    /// Older snapshots merged these aliases into `entry_facades` at `.`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_entry_aliases"
    )]
    pub app_entry_facade: Option<EntryAliases>,
    /// Reachable host attachments keyed by `(entry name, attachment key)`.
    #[serde(default, with = "pair_entries")]
    pub host_slots: BTreeMap<(String, String), HostSlotPresence>,
    /// Material wire signatures keyed by shader name, when recorded by the compiler.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_unique_map"
    )]
    pub materials: Option<BTreeMap<String, MaterialAbi>>,
}

impl AbiSnapshot {
    pub(crate) fn with_entries(mut self, interface: Option<&PublicInterfaceModel>) -> Self {
        if let Some(interface) = interface {
            self.public_entries = Some(
                interface
                    .mounts()
                    .map(|(name, _)| name.to_owned())
                    .collect(),
            );
            self.entry_parameter_types = Some(interface.entry_parameter_types.clone());
            self.entry_parameters = Some(
                interface
                    .mounts()
                    .flat_map(|(entry, signature)| {
                        signature.parameters.iter().map(move |(name, parameter)| {
                            ((entry.to_owned(), name.clone()), parameter.required())
                        })
                    })
                    .collect(),
            );
            if let Some(facades) = interface.facade_components() {
                let aliases = |entries: &BTreeMap<String, crate::public_interface::Origin>| {
                    entries
                        .iter()
                        .filter_map(|(name, origin)| {
                            let signature = interface.components.get(origin)?;
                            // Generic components can be Mod targets and have no mount input contract.
                            let parameters = if signature.type_parameters == 0 {
                                signature
                                    .parameters
                                    .iter()
                                    .map(|(name, parameter)| (name.clone(), parameter.required()))
                                    .collect()
                            } else {
                                BTreeMap::new()
                            };
                            Some((name.clone(), parameters))
                        })
                        .collect()
                };
                self.entry_facades = Some(
                    facades
                        .exports
                        .iter()
                        .map(|(path, entries)| (path.clone(), aliases(entries)))
                        .collect(),
                );
                self.app_entry_facade = Some(aliases(&facades.app_entry));
            }
        }
        self
    }

    fn has_legacy_root_facade(&self) -> bool {
        self.app_entry_facade.is_none()
            && self
                .entry_facades
                .as_ref()
                .is_some_and(|facades| facades.contains_key("."))
    }
}

/// Whether a host attachment is present through every structural path of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostSlotPresence {
    /// The attachment may be absent, for example in an optional branch or loop.
    Conditional,
    /// The attachment exists regardless of branch selection or loop contents.
    Unconditional,
}

/// Type contract for a slot that Mods can import.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ExportedTokenAbi {
    /// Frozen slot type tag.
    pub slot_type_tag: u8,
    /// Canonical discriminant ABI hash for `DiscreteEnum` slots.
    pub type_abi_hash: u64,
}

mod pair_entries {
    use super::*;

    type Entries<T> = BTreeMap<(String, String), T>;
    type Pairs<T> = Vec<((String, String), T)>;

    pub(super) fn serialize<S: serde::Serializer, T: Serialize>(
        entries: &Entries<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(entries)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<Entries<T>, D::Error> {
        unique_entries(Pairs::deserialize(deserializer)?)
    }

    pub(super) fn serialize_optional<S: serde::Serializer, T: Serialize>(
        entries: &Option<Entries<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match entries {
            Some(entries) => serialize(entries, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize_optional<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<Option<Entries<T>>, D::Error> {
        Option::<Pairs<T>>::deserialize(deserializer)?
            .map(unique_entries)
            .transpose()
    }

    fn unique_entries<T, E: serde::de::Error>(pairs: Pairs<T>) -> Result<Entries<T>, E> {
        let mut result = Entries::new();
        for (key, value) in pairs {
            match result.entry(key) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(value);
                }
                std::collections::btree_map::Entry::Occupied(entry) => {
                    let (owner, name) = entry.key();
                    return Err(serde::de::Error::custom(format_args!(
                        "duplicate ABI snapshot key `{owner}.{name}`"
                    )));
                }
            }
        }
        Ok(result)
    }
}

fn deserialize_entry_facades<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<EntryFacades>, D::Error> {
    deserialize_optional_unique_map::<D, UniqueMap<UniqueMap<bool>>>(deserializer).map(|facades| {
        facades.map(|facades| {
            facades
                .into_iter()
                .map(|(path, entries)| (path, unique_entry_aliases(entries.0)))
                .collect()
        })
    })
}

fn deserialize_entry_aliases<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<EntryAliases>, D::Error> {
    deserialize_optional_unique_map::<D, UniqueMap<bool>>(deserializer)
        .map(|entries| entries.map(unique_entry_aliases))
}

fn unique_entry_aliases(entries: BTreeMap<String, UniqueMap<bool>>) -> EntryAliases {
    entries
        .into_iter()
        .map(|(name, parameters)| (name, parameters.0))
        .collect()
}

fn deserialize_optional_unique_map<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, T>>, D::Error> {
    Option::<UniqueMap<T>>::deserialize(deserializer).map(|map| map.map(|map| map.0))
}

fn deserialize_unique_map<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    UniqueMap::deserialize(deserializer).map(|map| map.0)
}

struct UniqueMap<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for UniqueMap<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapVisitor<T> {
            type Value = UniqueMap<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an ABI snapshot object with unique keys")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut result = BTreeMap::new();
                while let Some(key) = map.next_key()? {
                    match result.entry(key) {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(map.next_value()?);
                        }
                        std::collections::btree_map::Entry::Occupied(entry) => {
                            return Err(serde::de::Error::custom(format_args!(
                                "duplicate ABI snapshot key `{}`",
                                entry.key()
                            )));
                        }
                    }
                }
                Ok(UniqueMap(result))
            }
        }

        deserializer.deserialize_map(MapVisitor(PhantomData))
    }
}

/// Reports the impact of evolving an App from `old` to `new` using the resolved lint levels.
/// Presentation hash changes alone are compatible.
pub fn diff_app_abi(
    old: &AbiSnapshot,
    new: &AbiSnapshot,
    lints: &ResolvedLintConfig,
    manifest_path: &str,
) -> Vec<CompilerDiagnostic> {
    let mut diagnostics = Vec::new();
    let entry_lists = old.public_entries.as_ref().zip(new.public_entries.as_ref());
    let parameters = old
        .entry_parameters
        .as_ref()
        .zip(new.entry_parameters.as_ref());
    let facades = old.entry_facades.as_ref().zip(new.entry_facades.as_ref());
    let legacy_root = old.has_legacy_root_facade() || new.has_legacy_root_facade();
    let mut missing_types = false;
    if let (Some((previous, current)), Some(entries)) = (parameters, &new.public_entries) {
        let types = old
            .entry_parameter_types
            .as_ref()
            .zip(new.entry_parameter_types.as_ref());
        for key @ (entry, name) in previous.keys() {
            if !entries.contains(entry) {
                continue;
            }
            let (rule, change) = if !current.contains_key(key) {
                ("app_breaking_entry_param_removed", "removed or renamed")
            } else {
                match types.and_then(|(old, new)| new.accepts_previous(old, key)) {
                    Some(true) => continue,
                    Some(false) => (
                        "app_breaking_entry_param_type_changed",
                        "narrowed the accepted values of",
                    ),
                    None => {
                        missing_types = true;
                        continue;
                    }
                }
            };
            diagnostics.extend(CompilerDiagnostic::from_lint(
                lints,
                rule,
                manifest_path,
                None,
                format!("public mount entry `{entry}` {change} parameter `{name}`"),
            ));
        }
    }
    let missing: Vec<_> = [
        (entry_lists.is_none(), "entry lists"),
        (parameters.is_none(), "entry parameter metadata"),
        (missing_types, "entry parameter type metadata"),
        (facades.is_none(), "entry facade metadata"),
        (legacy_root, "explicit root export metadata"),
    ]
    .into_iter()
    .filter_map(|(missing, name)| missing.then_some(name))
    .collect();
    if !missing.is_empty() {
        let missing = missing.join(", ");
        diagnostics.extend(CompilerDiagnostic::from_lint(
            lints,
            "app_entry_snapshot_incomplete",
            manifest_path,
            None,
            format!("Public entry comparison is incomplete. Regenerate missing {missing} from the original revision. Facades that exceed the expansion budget are omitted."),
        ));
    }
    if let Some((previous, current)) = entry_lists {
        for entry in previous.difference(current) {
            diagnostics.extend(CompilerDiagnostic::from_lint(
                lints,
                "app_breaking_entry_removed",
                manifest_path,
                None,
                format!("public mount entry `{entry}` was removed or renamed"),
            ));
        }
    }
    let mut newly_required = BTreeSet::new();
    if let Some((previous, current)) = parameters {
        let fallback;
        let old_entries = if let Some(entries) = &old.public_entries {
            entries
        } else {
            fallback = previous.keys().map(|(entry, _)| entry.clone()).collect();
            &fallback
        };
        for (key @ (entry, name), &required) in current {
            if required && old_entries.contains(entry) && previous.get(key) != Some(&true) {
                newly_required.insert((entry.as_str(), name.as_str()));
                diagnostics.extend(CompilerDiagnostic::from_lint(
                    lints,
                    "app_breaking_entry_param_required",
                    manifest_path,
                    None,
                    format!("public mount entry `{entry}` now requires parameter `{name}`"),
                ));
            }
        }
    }
    if let Some((previous, current)) = facades {
        let exports = previous
            .iter()
            .filter(|(path, _)| !legacy_root || *path != ".");
        for (path, entries) in exports.clone() {
            if entries.is_empty() && !current.contains_key(path) {
                diagnostics.extend(CompilerDiagnostic::from_lint(
                    lints,
                    "app_breaking_entry_removed",
                    manifest_path,
                    None,
                    format!("public export path `{path}` was removed"),
                ));
            }
        }
        let exports = exports.flat_map(|(path, entries)| {
            let next = current.get(path);
            entries.iter().map(move |(entry, params)| {
                (
                    path.as_str(),
                    entry,
                    params,
                    next.and_then(|entries| entries.get(entry)),
                )
            })
        });
        let app_entry = old
            .app_entry_facade
            .as_ref()
            .zip(new.app_entry_facade.as_ref());
        let app_entry = app_entry.into_iter().flat_map(|(old_entry, new_entry)| {
            old_entry.iter().filter_map(move |(entry, params)| {
                if previous
                    .get(".")
                    .is_some_and(|entries| entries.contains_key(entry))
                {
                    return None;
                }
                let after = current
                    .get(".")
                    .and_then(|entries| entries.get(entry))
                    .or_else(|| new_entry.get(entry));
                Some((".", entry, params, after))
            })
        });
        for (path, entry, params, after) in exports.chain(app_entry) {
            if let Some(after) = after {
                for (name, &required) in after {
                    if required
                        && params.get(name) != Some(&true)
                        && !newly_required.contains(&(entry.as_str(), name.as_str()))
                    {
                        diagnostics.extend(CompilerDiagnostic::from_lint(
                            lints, "app_breaking_entry_param_required", manifest_path, None,
                            format!("public export `{path}` entry `{entry}` now requires parameter `{name}`"),
                        ));
                    }
                }
            } else if !entry_lists
                .is_some_and(|(old, new)| old.contains(entry) && !new.contains(entry))
            {
                diagnostics.extend(CompilerDiagnostic::from_lint(
                    lints,
                    "app_breaking_entry_removed",
                    manifest_path,
                    None,
                    format!("public export `{path}` entry `{entry}` was removed or renamed"),
                ));
            }
        }
    }
    for (key, &old_caps) in &old.export_parts {
        let (component, part) = key;
        let (rule, message) = match new.export_parts.get(key) {
            None => (
                "mod_breaking_part_removed",
                format!("export part `{component}.{part}` was removed (W601 stale Mod target)"),
            ),
            Some(&new_caps) if old_caps & !new_caps != 0 => {
                let revoked = old_caps & !new_caps;
                (
                    "mod_breaking_cap_narrowed",
                    format!(
                        "export part `{component}.{part}` revoked capability bits 0x{revoked:02x} (W602 Mod rollback)"
                    ),
                )
            }
            Some(_) => continue,
        };
        diagnostics.extend(CompilerDiagnostic::from_lint(
            lints,
            rule,
            manifest_path,
            None,
            message,
        ));
    }
    for (path, old_token) in &old.exported_tokens {
        let message = match new.exported_tokens.get(path) {
            None => format!("exported token `{path}` was removed (E612 Mod rollback)"),
            Some(token) if old_token.slot_type_tag != token.slot_type_tag => format!(
                "exported token `{path}` changed slot type tag from {} to {} (E612 Mod rollback)",
                old_token.slot_type_tag, token.slot_type_tag,
            ),
            Some(token)
                if token.slot_type_tag == SLOT_TYPE_TAG_DISCRETE_ENUM
                    && old_token.type_abi_hash != token.type_abi_hash =>
            {
                format!("exported token `{path}` changed its DiscreteEnum ABI (E612 Mod rollback)")
            }
            Some(_) => continue,
        };
        diagnostics.extend(CompilerDiagnostic::from_lint(
            lints,
            "mod_breaking_token_abi",
            manifest_path,
            None,
            message,
        ));
    }
    for (contract @ (entry, key), &old_presence) in &old.host_slots {
        let change = match new.host_slots.get(contract) {
            None => "was removed",
            Some(&presence) if presence < old_presence => "is no longer unconditional",
            Some(_) => continue,
        };
        diagnostics.extend(CompilerDiagnostic::from_lint(
            lints,
            "app_breaking_host_slot_removed",
            manifest_path,
            None,
            format!("host_slot key `{key}` in entry `{entry}` {change}. Host attachments to it must be updated."),
        ));
    }
    if let (Some(old), Some(new)) = (&old.materials, &new.materials) {
        for (name, before) in old {
            let change = match new.get(name) {
                None => "was removed".to_owned(),
                Some(after) if before != after => format!(
                    "changed parameter ABI from 0x{:016x} ({} bytes) to 0x{:016x} ({} bytes)",
                    before.param_schema_hash,
                    before.byte_size,
                    after.param_schema_hash,
                    after.byte_size,
                ),
                Some(_) => continue,
            };
            diagnostics.extend(CompilerDiagnostic::from_lint(
                lints,
                "app_material_abi_changed",
                manifest_path,
                None,
                format!("material shader `{name}` {change}"),
            ));
        }
        for name in new.keys().filter(|name| !old.contains_key(*name)) {
            diagnostics.extend(CompilerDiagnostic::from_lint(
                lints,
                "app_material_abi_changed",
                manifest_path,
                None,
                format!("material shader `{name}` was added"),
            ));
        }
    }
    if old.host_schema_hash != new.host_schema_hash {
        diagnostics.extend(CompilerDiagnostic::from_lint(
            lints,
            "host_schema_hash_changed",
            manifest_path,
            None,
            "HostSchemaHash changed. Rebuild the host FFI bindings.",
        ));
    }
    diagnostics
}
