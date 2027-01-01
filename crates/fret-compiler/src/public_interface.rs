//! Checked package and component interfaces shared by source tools and ABI snapshots.

mod hir;
pub(crate) use hir::root_prop_interfaces_hir;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{EventField, LibraryApiSnapshot, LibraryParameter, LibrarySymbol, SlotContract};
use fret_loader::EntryPortDesc;

pub(crate) type Origin = (usize, u32);
pub(crate) type Bindings = BTreeMap<String, InterfaceBinding>;
type ComponentAliases = BTreeMap<String, Origin>;

const MAX_FACADE_ENTRIES: usize = 4_096;
pub(crate) const MAX_FACADE_NAME_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default)]
pub(crate) struct FacadeComponents {
    pub(crate) exports: BTreeMap<String, ComponentAliases>,
    pub(crate) app_entry: ComponentAliases,
}

struct FacadeBudget {
    entries: usize,
    name_bytes: usize,
}

impl FacadeBudget {
    fn charge_name(&mut self, bytes: usize) -> Option<()> {
        self.name_bytes = self.name_bytes.checked_sub(bytes)?;
        Some(())
    }
}

#[derive(Debug)]
pub(crate) enum InterfaceBinding {
    Component(Origin),
    Symbol(LibrarySymbol),
}

/// A host binding's authored location in a bus namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostBusMember {
    pub(crate) module: String,
    pub(crate) bus: String,
    pub(crate) member: String,
    pub(crate) package_visible: bool,
}

impl HostBusMember {
    /// Normalized compiler input path of the declaring module.
    pub fn module(&self) -> &str {
        &self.module
    }

    /// Original PascalCase bus name, before imports and wire-key derivation.
    pub fn bus(&self) -> &str {
        &self.bus
    }

    /// Original member name, before any explicit wire-key override.
    pub fn member(&self) -> &str {
        &self.member
    }

    /// Whether the declaring bus uses `export(package)`.
    pub fn is_package_visible(&self) -> bool {
        self.package_visible
    }
}

/// Source-only namespace metadata indexed by canonical host wire key.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HostBusNamespaces {
    pub(crate) externs: BTreeMap<String, HostBusMember>,
    pub(crate) actions: BTreeMap<String, HostBusMember>,
}

impl HostBusNamespaces {
    /// Namespaced externs, including readonly slots.
    pub fn externs(&self) -> &BTreeMap<String, HostBusMember> {
        &self.externs
    }

    /// Namespaced actions, including those without a payload.
    pub fn actions(&self) -> &BTreeMap<String, HostBusMember> {
        &self.actions
    }
}

/// A linked package's public facades, mount entries, and checked source declarations.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct PublicInterfaceModel {
    pub(crate) host_bus_namespaces: HostBusNamespaces,
    pub(crate) package: String,
    pub(crate) exports: BTreeMap<String, Bindings>,
    pub(crate) app_entry_fallback: Option<Bindings>,
    pub(crate) namespaces: BTreeMap<String, Bindings>,
    pub(crate) provenance: BTreeMap<String, String>,
    pub(crate) nominal_types: BTreeMap<String, LibrarySymbol>,
    pub(crate) dependency_packages: Vec<crate::library_api::DependencyPackage>,
    pub(crate) truncated_dependency_exports: bool,
    pub(crate) dependency_exports: crate::library_api::DependencyExports,
    pub(crate) types: PublicTypeGraph,
    pub(crate) components: BTreeMap<Origin, PublicEntryInterface>,
    pub(crate) modules: BTreeMap<String, usize>,
    pub(crate) mounts: BTreeMap<String, Origin>,
    pub(crate) entry_parameter_types: crate::semver_check::EntryParameterTypes,
    pub(crate) entry_ports: BTreeMap<(String, String), EntryPortDesc>,
    pub(crate) event_abi: BTreeMap<Origin, crate::semver_check::EventSignatures>,
    facade_components: Option<FacadeComponents>,
}

impl PublicInterfaceModel {
    /// Builds a [`PublicInterfaceModel`] purely from Arena HIR snapshots, scopes,
    /// item tables, and [`crate::query::CompiledLibrary`] summaries (zero CST traversal).
    pub(crate) fn from_hir(inputs: &crate::query::Inputs, root: crate::query::PackageId) -> Self {
        hir::build(inputs, root)
    }

    /// Returns source namespace information for the checked host bindings.
    pub fn host_bus_namespaces(&self) -> &HostBusNamespaces {
        &self.host_bus_namespaces
    }

    fn binding(&self, path: &str, name: &str) -> Option<&InterfaceBinding> {
        self.exports
            .get(path)
            .and_then(|bindings| self.qualified_binding(bindings, name))
            .or_else(|| {
                let bindings = self.app_entry_fallback.as_ref().filter(|_| path == ".")?;
                self.qualified_binding(bindings, name)
            })
    }

    fn qualified_binding<'a>(
        &'a self,
        mut bindings: &'a Bindings,
        name: &str,
    ) -> Option<&'a InterfaceBinding> {
        let mut segments = name.split("::").peekable();
        while let Some(segment) = segments.next() {
            let binding = bindings.get(segment)?;
            if segments.peek().is_none() {
                return Some(binding);
            }
            let InterfaceBinding::Symbol(LibrarySymbol::Namespace { module }) = binding else {
                return None;
            };
            bindings = self.namespaces.get(module)?;
        }
        None
    }

    /// Looks up a component by manifest export path and visible name, including namespace aliases.
    /// At `.` this also supports local lookups in the App entry module.
    #[must_use]
    pub fn entry(&self, path: &str, name: &str) -> Option<&PublicEntryInterface> {
        let InterfaceBinding::Component(origin) = self.binding(path, name)? else {
            return None;
        };
        self.components.get(origin)
    }

    /// Looks up a non-component export, including skins, functions and nominal bindings.
    #[must_use]
    pub fn declaration(&self, path: &str, name: &str) -> Option<&LibrarySymbol> {
        let InterfaceBinding::Symbol(symbol) = self.binding(path, name)? else {
            return None;
        };
        Some(symbol)
    }

    /// Iterates the App's public ROM mount names and their checked interfaces.
    pub fn mounts(&self) -> impl Iterator<Item = (&str, &PublicEntryInterface)> {
        self.mounts
            .iter()
            .filter_map(|(name, origin)| Some((name.as_str(), self.components.get(origin)?)))
    }

    /// Iterates explicit manifest component exports, including qualified aliases and subpaths.
    /// Yields no entries if the package exceeds the facade expansion budget.
    pub fn facade_entries(&self) -> impl Iterator<Item = (&str, &str, &PublicEntryInterface)> {
        self.facade_components()
            .into_iter()
            .flat_map(|facades| &facades.exports)
            .flat_map(|(path, entries)| {
                entries.iter().filter_map(|(name, origin)| {
                    Some((path.as_str(), name.as_str(), self.components.get(origin)?))
                })
            })
    }

    pub(crate) fn facade_components(&self) -> Option<&FacadeComponents> {
        self.facade_components.as_ref()
    }

    fn index_facades(&mut self) {
        self.facade_components = self.index_facade_entries();
    }

    fn index_facade_entries(&self) -> Option<FacadeComponents> {
        let mut budget = FacadeBudget {
            entries: MAX_FACADE_ENTRIES,
            name_bytes: MAX_FACADE_NAME_BYTES,
        };
        let mut facades = FacadeComponents::default();
        for (path, bindings) in &self.exports {
            budget.charge_name(path.len())?;
            facades
                .exports
                .insert(path.clone(), self.index_components(bindings, &mut budget)?);
        }
        if let Some(bindings) = &self.app_entry_fallback {
            facades.app_entry = self.index_components(bindings, &mut budget)?;
        }
        Some(facades)
    }

    fn index_components(
        &self,
        bindings: &Bindings,
        budget: &mut FacadeBudget,
    ) -> Option<ComponentAliases> {
        let mut entries = ComponentAliases::new();
        let mut prefix = String::new();
        let mut ancestors = BTreeSet::new();
        let mut stack = vec![(bindings.iter(), None)];
        while let Some((bindings, _)) = stack.last_mut() {
            let Some((name, binding)) = bindings.next() else {
                if let Some((_, Some((module, prefix_len)))) = stack.pop() {
                    ancestors.remove(module);
                    prefix.truncate(prefix_len);
                }
                continue;
            };
            // Charge every visit, including paths through namespaces with no components.
            budget.charge_name(prefix.len().checked_add(name.len())?)?;
            match binding {
                InterfaceBinding::Component(origin) => {
                    budget.entries = budget.entries.checked_sub(1)?;
                    if let Some(signature) = self.components.get(origin)
                        && signature.type_parameters == 0
                    {
                        for parameter in signature.parameters.keys() {
                            // Account for repeated parameter entries in the serialized facade too.
                            budget.charge_name(parameter.len().saturating_add(8))?;
                        }
                    }
                    entries.insert(format!("{prefix}{name}"), *origin);
                }
                InterfaceBinding::Symbol(LibrarySymbol::Namespace { module })
                    if let Some(bindings) = self.namespaces.get(module)
                        && ancestors.insert(module.as_str()) =>
                {
                    let prefix_len = prefix.len();
                    prefix.push_str(name);
                    prefix.push_str("::");
                    stack.push((bindings.iter(), Some((module.as_str(), prefix_len))));
                }
                InterfaceBinding::Symbol(_) => {}
            }
        }
        Some(entries)
    }

    /// Looks up an interface by normalized compiler source path and declaration offset.
    #[must_use]
    pub fn component(&self, path: &str, start: u32) -> Option<&PublicEntryInterface> {
        self.components.get(&(*self.modules.get(path)?, start))
    }

    /// Iterates the resolved root spreads by source module and declaration start.
    pub fn forwarded_roots(&self) -> impl Iterator<Item = (&str, u32, &ForwardedRoot)> {
        self.modules.iter().flat_map(|(path, &module)| {
            self.components
                .range((module, 0)..=(module, u32::MAX))
                .flat_map(move |(&(_, start), interface)| {
                    interface
                        .root_targets()
                        .map(move |root| (path.as_str(), start, root))
                })
        })
    }

    /// Indexed type nodes referenced by the checked interfaces.
    #[must_use]
    pub fn types(&self) -> &PublicTypeGraph {
        &self.types
    }

    /// Source-level nominal definitions, keyed by declaration ID.
    #[must_use]
    pub fn nominal_types(&self) -> &BTreeMap<String, LibrarySymbol> {
        &self.nominal_types
    }

    pub(crate) fn library_snapshot(&self) -> LibraryApiSnapshot {
        let symbols = |bindings: &Bindings| {
            bindings
                .iter()
                .filter_map(|(name, binding)| {
                    let symbol = match binding {
                        InterfaceBinding::Component(origin) => {
                            self.components.get(origin)?.symbol()
                        }
                        InterfaceBinding::Symbol(symbol) => symbol.clone(),
                    };
                    Some((name.clone(), symbol))
                })
                .collect()
        };
        LibraryApiSnapshot {
            schema_version: crate::library_api::VERSION,
            package: self.package.clone(),
            exports: self
                .exports
                .iter()
                .map(|(path, bindings)| (path.clone(), symbols(bindings)))
                .collect(),
            namespaces: self
                .namespaces
                .iter()
                .map(|(name, bindings)| (name.clone(), symbols(bindings)))
                .collect(),
            provenance: self.provenance.clone(),
            nominal_types: self.nominal_types.clone(),
            dependency_packages: self.dependency_packages.clone(),
            truncated_dependency_exports: self.truncated_dependency_exports,
            dependency_exports: self.dependency_exports.clone(),
            type_graph: self.types.clone(),
            truncated_types: false,
        }
    }
}

impl crate::MemoryPackageFs {
    /// Recovers root-prop interfaces from an editor's possibly incomplete package.
    /// The result describes structurally checked spread chains and can be queried by source location.
    #[must_use]
    pub fn root_prop_interfaces(&self, package_root: &str) -> Option<PublicInterfaceModel> {
        root_prop_interfaces_hir(self, package_root)
    }
}

/// A component's checked invocation and host port contract.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicEntryInterface {
    /// Arity of the declaration's generic type parameters.
    pub type_parameters: usize,
    /// Input ports and optional or required write channels.
    pub parameters: BTreeMap<String, LibraryParameter>,
    /// Authored writable-port ownership, independent of the current ABI direction.
    pub inout_kinds: BTreeMap<String, crate::hir::InoutKind>,
    /// Output ports, keyed by name and carrying their checked type IDs.
    pub outputs: BTreeMap<String, String>,
    /// Event ports and their ordered payload types.
    pub events: BTreeMap<String, Vec<EventField>>,
    /// Checked fills and their capabilities, keyed by slot name.
    pub slots: BTreeMap<String, SlotContract>,
    /// Capability masks keyed by exported part name.
    pub parts: BTreeMap<String, u16>,
    /// The capability mask declared on this component's root props parameter.
    pub root_capability_mask: Option<u16>,
    /// Whether the component supplies exactly one flow root.
    pub single_flow_root: bool,
    /// Terminal node reached by forwarding `...root` through component calls.
    pub forwarded_root: Option<ForwardedRoot>,
    /// Separate terminal targets when the grant is partitioned across nodes.
    pub root_slices: Vec<ForwardedRoot>,
    /// Nominal controller path and optional role endpoint.
    pub wraps: Option<crate::sema::component::WrappedControllerSummary>,
}

impl PublicEntryInterface {
    /// All projected spread destinations, including a single unsplit root.
    pub fn root_targets(&self) -> impl Iterator<Item = &ForwardedRoot> {
        self.forwarded_root.iter().chain(&self.root_slices)
    }

    fn symbol(&self) -> LibrarySymbol {
        LibrarySymbol::Component {
            type_parameters: self.type_parameters,
            parameters: self.parameters.clone(),
            outputs: self.outputs.clone(),
            events: self.events.clone(),
            slots: self.slots.clone(),
            parts: self.parts.clone(),
            root_capability_mask: self.root_capability_mask,
            root_exclusions: {
                let mut excluded = BTreeMap::new();
                for root in self.root_targets() {
                    for (key, bits) in &root.exclusions {
                        let mask = bits & root.capability_mask & crate::sema::root_caps(key);
                        if mask != 0 {
                            *excluded.entry(key.clone()).or_insert(0u16) |= mask;
                        }
                    }
                }
                excluded
            },
            single_flow_root: self.single_flow_root,
            forwarded_root_tag: self.forwarded_root.as_ref().map(|root| root.tag.clone()),
        }
    }
}

/// The terminal node and effective capability grant of a checked root spread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ForwardedRoot {
    /// Normalized compiler source path in which the terminal tag is resolved.
    pub path: String,
    /// Terminal tag spelling in its declaring module.
    pub tag: String,
    /// The intersection of all `Props` grants in the chain.
    pub capability_mask: u16,
    /// Capabilities from which each named property has been subtracted.
    pub exclusions: BTreeMap<String, u16>,
}

impl ForwardedRoot {
    /// Border shorthand fields that can be forwarded independently at this target.
    /// Other properties have no independently forwardable fields.
    pub fn allowed_record_fields(&self, name: &str) -> impl Iterator<Item = &'static str> {
        let excluded = self.exclusions.get(name).copied().unwrap_or_default();
        crate::sema::border_fields(name)
            .into_iter()
            .flatten()
            .filter_map(move |(field, atom)| {
                (crate::sema::root_caps(atom) & excluded == 0 && self.allows_property(atom))
                    .then_some(field)
            })
    }

    /// Whether a property has all of its required capabilities at this target.
    pub fn allows_property(&self, name: &str) -> bool {
        let Some(prop) = fret_loader::schema::BuiltinProp::from_name(name) else {
            return false;
        };
        let required = prop.root_caps();
        let excluded = self
            .exclusions
            .get(prop.as_str())
            .copied()
            .unwrap_or_default();
        required != 0
            && required & (self.capability_mask & !excluded) == required
            && crate::sema::root_keys(name).all(|atom| {
                self.exclusions
                    .get(atom)
                    .is_none_or(|bits| bits & required == 0)
            })
    }

    /// Iterates the authored names of the capabilities that reach this node.
    pub fn capabilities(&self) -> impl Iterator<Item = &'static str> {
        capability_names(self.capability_mask)
    }
}

pub(crate) fn capability_names(mask: u16) -> impl Iterator<Item = &'static str> {
    use fret_loader::schema::*;
    let split = if mask & CAP_LAYOUT == CAP_LAYOUT {
        0
    } else {
        CAP_LAYOUT
    };
    [
        (CAP_LAYOUT_SHARED & !split, "Layout"),
        (CAP_LAYOUT_SHARED & split, "LayoutShared"),
        (CAP_PLACEMENT & split, "Placement"),
        (CAP_BOX_LAYOUT & split, "BoxLayout"),
        (CAP_PAINT, "Paint"),
        (CAP_COMPOSITE, "Composite"),
        (CAP_TYPOGRAPHY, "Typography"),
        (CAP_TRANSFORM, "Transform"),
        (CAP_MOTION, "Motion"),
        (CAP_A11Y, "A11y"),
        (CAP_HIT, "Hit"),
    ]
    .into_iter()
    .filter_map(move |(bit, name)| (mask & bit != 0).then_some(name))
}

/// A flat type graph. Composite edges refer to other nodes by ID, and nominal
/// edges refer to declarations so recursive types do not expand indefinitely.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PublicTypeGraph {
    #[serde(flatten)]
    pub(crate) nodes: BTreeMap<String, PublicType>,
}

impl PublicTypeGraph {
    /// Returns the shape of a checked type reference.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&PublicType> {
        self.nodes.get(id)
    }

    /// Iterates over all `(id, shape)` entries in deterministic order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &PublicType)> {
        self.nodes.iter().map(|(id, ty)| (id.as_str(), ty))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// A checked type node. `Option` is the v1 union of a value type and `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "shape", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PublicType {
    /// A built-in type or source-level refinement of a built-in type.
    Atom(String),
    /// A generic parameter by position.
    Parameter(usize),
    /// Nominal declaration and the type arguments supplied to it.
    Nominal {
        /// ID of the declared struct or enum.
        declaration: String,
        /// Type argument IDs in declaration order.
        arguments: Vec<String>,
    },
    /// An anonymous record with fields in ABI order.
    Record(Vec<(String, String)>),
    /// A positional product type.
    Tuple(Vec<String>),
    /// A list of elements of one type.
    List(String),
    /// A nullable union.
    Option(String),
    /// A virtual adapter over rows of one type.
    VirtualAdapter(String),
    /// Public key and value type links.
    KeyedTable(String, String),
}

impl PublicType {
    pub(crate) fn id(&self) -> String {
        let (kind, edges): (&[u8], Vec<&str>) = match self {
            Self::Atom(name) => return name.clone(),
            Self::Parameter(position) => return format!("#{position}"),
            Self::Nominal {
                declaration,
                arguments,
            } if arguments.is_empty() => {
                return declaration.clone();
            }
            Self::Nominal {
                declaration,
                arguments,
            } => (
                b"nominal",
                std::iter::once(declaration.as_str())
                    .chain(arguments.iter().map(String::as_str))
                    .collect(),
            ),
            Self::Record(fields) => (
                b"record",
                fields
                    .iter()
                    .flat_map(|(name, ty)| [name.as_str(), ty.as_str()])
                    .collect(),
            ),
            Self::Tuple(fields) => (b"tuple", fields.iter().map(String::as_str).collect()),
            Self::List(item) => (b"list", vec![item]),
            Self::Option(item) => (b"option", vec![item]),
            Self::KeyedTable(k, v) => (b"keyed_table", vec![k, v]),
            Self::VirtualAdapter(item) => (b"virtual_adapter", vec![item]),
        };
        let mut hash = crate::Blake3Hasher::new();
        hash.update(kind);
        for edge in edges {
            hash.update(&(edge.len() as u64).to_le_bytes());
            hash.update(edge.as_bytes());
        }
        format!("~{}", digest_hex(hash))
    }
}

pub(crate) fn digest_hex(hash: crate::Blake3Hasher) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(32);
    for byte in hash.finalize().into_iter().take(16) {
        let _ = write!(output, "{byte:02x}");
    }
    output
}
