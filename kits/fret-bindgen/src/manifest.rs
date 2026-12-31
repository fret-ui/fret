use std::collections::BTreeMap;

use fret_data::{UiBlueprint, asset::AssetUri};

use crate::{ActionHandle, HostSchemaHash, SymbolAnchor, paths::PathHandle};

/// Linked host contracts and source pins for a generated module.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindingManifest {
    /// Fingerprint of the App's verified host bus tables.
    pub schema_hash: HostSchemaHash,
    /// Digest of the engine schema when generation checks a pinned manifest.
    pub engine_schema_digest: Option<String>,
    /// Rust types materialized from public host bus types.
    pub type_signatures: BTreeMap<String, String>,
    /// Extern paths and their host access types.
    pub paths: Vec<BindingPath>,
    /// Action payloads keyed by their host names.
    pub actions: BTreeMap<String, BindingPayload>,
    /// App-wide entry ports, in verified ABI table order.
    pub entry_ports: Vec<EntryPort>,
    /// Source revisions and namespaces captured during blueprint loading.
    pub dependencies: Vec<DependencyPin>,
    /// Mappings from Fret declarations to generated Rust definitions.
    pub symbols: Vec<SymbolAnchor>,
}

/// Role of a port in the exported component's ABI.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryPortKind {
    /// Input supplied to the component.
    Parameter = 0,
    /// Event emitted by the component.
    Event = 1,
    /// Value exposed by the component for the host to read.
    Output = 2,
}

/// A verified `EntryPortDesc` projected into the generated host contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryPort {
    /// Hash of the exported component name.
    pub entry_hash: u64,
    /// Hash of the port name within the component.
    pub name_hash: u64,
    /// ABI fingerprint of the port's value or payload layout.
    pub type_layout_hash: u64,
    /// Role of this port in the host contract.
    pub kind: EntryPortKind,
    /// Whether the host must supply this port when mounting the entry.
    pub required: bool,
    /// Whether the port supports two-way binding.
    pub inout: bool,
    /// Port identifier assigned by the compiled App.
    pub id: u16,
}

/// The shape declared by a public action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingPayload {
    /// The action carries no payload.
    Unit,
    /// The action carries one positional value.
    Tuple {
        /// Fret type of the positional value.
        source_type: String,
        /// Rust type used to represent the value in the generated action enum.
        rust_type: String,
    },
    /// The action carries a sequence of named fields in declaration order.
    NamedFields(Vec<BindingPayloadField>),
}

/// One named field of an action payload and its host representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingPayloadField {
    /// Field name from the Fret action declaration.
    pub name: String,
    /// Declared Fret type of the field.
    pub source_type: String,
    /// Rust type emitted for this field.
    pub rust_type: String,
}

/// An extern path exposed through the generated bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingPath {
    /// Host key used to look up the extern.
    pub name: String,
    /// Whether Fret can write to the extern.
    pub writable: bool,
    /// Rust value type used by the generated path handle.
    pub rust_type: String,
}

/// Identity of a source dependency used to compile the blueprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyPin {
    /// Canonical URI of the source asset.
    pub uri: AssetUri,
    /// Asset revision observed when the source was loaded.
    pub revision: u64,
    /// Namespace assigned to this source in the blueprint.
    pub namespace: String,
}

impl BindingManifest {
    pub(super) fn new(
        blueprint: &UiBlueprint,
        paths: &[PathHandle],
        actions: &[ActionHandle],
    ) -> Self {
        Self {
            paths: paths
                .iter()
                .map(|path| BindingPath {
                    name: path.name.source.clone(),
                    writable: path.writable,
                    rust_type: path.ty.rust().to_owned(),
                })
                .collect(),
            actions: actions
                .iter()
                .map(|action| (action.name.source.clone(), action.payload.manifest()))
                .collect(),
            dependencies: blueprint
                .dependencies
                .iter()
                .map(|dependency| DependencyPin {
                    uri: dependency.uri.clone(),
                    revision: dependency.rev,
                    namespace: dependency.namespace.to_string(),
                })
                .collect(),
            ..Self::default()
        }
    }
}
