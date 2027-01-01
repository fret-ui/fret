use std::collections::BTreeMap;

use fret_data::{UiBlueprint, asset::AssetUri};

use crate::{ActionHandle, HostSchemaHash, SymbolAnchor, paths::PathHandle};

/// Linked host contracts and source pins for a generated module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingManifest {
    pub(crate) schema_hash: HostSchemaHash,
    pub(crate) engine_schema_digest: Option<String>,
    pub(crate) type_signatures: BTreeMap<String, String>,
    pub(crate) paths: Vec<BindingPath>,
    pub(crate) actions: BTreeMap<String, BindingPayload>,
    pub(crate) entry_ports: Vec<EntryPort>,
    pub(crate) dependencies: Vec<DependencyPin>,
    pub(crate) symbols: Vec<SymbolAnchor>,
}

impl BindingManifest {
    /// Starts a binding contract for the specified verified host schema.
    pub fn new(schema_hash: HostSchemaHash) -> Self {
        Self {
            schema_hash,
            engine_schema_digest: None,
            type_signatures: BTreeMap::new(),
            paths: Vec::new(),
            actions: BTreeMap::new(),
            entry_ports: Vec::new(),
            dependencies: Vec::new(),
            symbols: Vec::new(),
        }
    }

    /// Fingerprint of the App's verified host bus tables.
    pub const fn schema_hash(&self) -> HostSchemaHash {
        self.schema_hash
    }

    /// Digest of the engine schema when generation checks a pinned manifest.
    pub fn engine_schema_digest(&self) -> Option<&str> {
        self.engine_schema_digest.as_deref()
    }

    /// Rust types materialized from public host bus types.
    pub const fn type_signatures(&self) -> &BTreeMap<String, String> {
        &self.type_signatures
    }

    /// Extern paths and their host access types.
    pub fn paths(&self) -> &[BindingPath] {
        &self.paths
    }

    /// Action payloads keyed by their host names.
    pub const fn actions(&self) -> &BTreeMap<String, BindingPayload> {
        &self.actions
    }

    /// App-wide entry ports, in verified ABI table order.
    pub fn entry_ports(&self) -> &[EntryPort] {
        &self.entry_ports
    }

    /// Source revisions and namespaces captured during blueprint loading.
    pub fn dependencies(&self) -> &[DependencyPin] {
        &self.dependencies
    }

    /// Mappings from Fret declarations to generated Rust definitions.
    pub fn symbols(&self) -> &[SymbolAnchor] {
        &self.symbols
    }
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
    pub(crate) entry_hash: u64,
    pub(crate) name_hash: u64,
    pub(crate) type_layout_hash: u64,
    pub(crate) kind: EntryPortKind,
    pub(crate) required: bool,
    pub(crate) inout: bool,
    pub(crate) id: u16,
}

impl EntryPort {
    /// Records the identity, layout and access flags of a compiled entry port.
    pub const fn new(
        entry_hash: u64,
        name_hash: u64,
        type_layout_hash: u64,
        kind: EntryPortKind,
        required: bool,
        inout: bool,
        id: u16,
    ) -> Self {
        Self {
            entry_hash,
            name_hash,
            type_layout_hash,
            kind,
            required,
            inout,
            id,
        }
    }

    /// Hash of the exported component name.
    pub const fn entry_hash(&self) -> u64 {
        self.entry_hash
    }

    /// Hash of the port name within the component.
    pub const fn name_hash(&self) -> u64 {
        self.name_hash
    }

    /// ABI fingerprint of the port's value or payload layout.
    pub const fn type_layout_hash(&self) -> u64 {
        self.type_layout_hash
    }

    /// Role of this port in the host contract.
    pub const fn kind(&self) -> EntryPortKind {
        self.kind
    }

    /// Whether the host must supply this port when mounting the entry.
    pub const fn required(&self) -> bool {
        self.required
    }

    /// Whether the port supports two-way binding.
    pub const fn inout(&self) -> bool {
        self.inout
    }

    /// Port identifier assigned by the compiled App.
    pub const fn id(&self) -> u16 {
        self.id
    }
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
    pub(crate) name: String,
    pub(crate) source_type: String,
    pub(crate) rust_type: String,
}

impl BindingPayloadField {
    /// Maps an action field from its declared type to its Rust type.
    pub const fn new(name: String, source_type: String, rust_type: String) -> Self {
        Self {
            name,
            source_type,
            rust_type,
        }
    }

    /// Field name from the Fret action declaration.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Declared Fret type of the field.
    pub fn source_type(&self) -> &str {
        &self.source_type
    }

    /// Rust type emitted for this field.
    pub fn rust_type(&self) -> &str {
        &self.rust_type
    }
}

/// An extern path exposed through the generated bindings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingPath {
    pub(crate) name: String,
    pub(crate) writable: bool,
    pub(crate) rust_type: String,
}

impl BindingPath {
    /// Describes the host access and Rust type of an extern path.
    pub const fn new(name: String, writable: bool, rust_type: String) -> Self {
        Self {
            name,
            writable,
            rust_type,
        }
    }

    /// Host key used to look up the extern.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether Fret can write to the extern.
    pub const fn writable(&self) -> bool {
        self.writable
    }

    /// Rust value type used by the generated path handle.
    pub fn rust_type(&self) -> &str {
        &self.rust_type
    }
}

/// Identity of a source dependency used to compile the blueprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyPin {
    pub(crate) uri: AssetUri,
    pub(crate) revision: u64,
    pub(crate) namespace: String,
}

impl DependencyPin {
    /// Pins a source revision in a blueprint namespace.
    pub const fn new(uri: AssetUri, revision: u64, namespace: String) -> Self {
        Self {
            uri,
            revision,
            namespace,
        }
    }

    /// Canonical URI of the source asset.
    pub const fn uri(&self) -> &AssetUri {
        &self.uri
    }

    /// Asset revision observed when the source was loaded.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Namespace assigned to this source in the blueprint.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }
}

impl BindingManifest {
    pub(super) fn from_blueprint(
        schema_hash: HostSchemaHash,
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
                    uri: dependency.uri().clone(),
                    revision: dependency.rev(),
                    namespace: dependency.namespace().to_string(),
                })
                .collect(),
            ..Self::new(schema_hash)
        }
    }
}
