//! Mounts declarative UI and reconciles edits against the live tree.
use crate::runtime::MountedBundle;
mod admission;
pub use admission::GpuAdmissionBudget;
mod analysis;
mod attachments;
pub(crate) mod configuration;
pub use attachments::DecoratorAttachment;
pub(crate) use configuration::{FocusRequest, settle_focus};
pub(crate) mod events;
pub use events::EventRoute;
mod instances;
pub(crate) mod keymap;
mod manifest;
mod module;
mod parts;
mod reconcile;
mod row_pool;
mod style;
mod text_config;
pub(crate) use style::{
    gpu::parse_color_matrix, text_effect::parse_str as parse_text_effect, valid_filter,
};
mod validation;
mod virtual_adapter;

pub use crate::handles::{LocalChannelPath, LocalPath, UntypedLocalPath};
pub use crate::runtime::mount::ControllerRevision;
pub use crate::runtime::mount::host_binding::{
    HostBindableMount, RawTokenHandle, TokenHandle, TokenValue,
};
pub use crate::schema::canonical_property;
pub use analysis::StaticAnalysis;
pub use instances::InstanceId;
pub use reconcile::HostTypeView;
#[doc(hidden)]
pub use reconcile::MountedBlueprint;
#[cfg(feature = "source")]
pub(crate) use reconcile::mount_internal;
#[cfg(feature = "hot-reload")]
pub use reconcile::patch_blueprint;
pub use reconcile::pool::{RowTemplateCandidate, RowTemplatePart};
pub use reconcile::{
    ControllerAnchor, ControllerCandidate, ControllerProjections, MountAdmission, MountPublication,
    ResidentMountCandidate, SubtreeBindings,
};
/// Whether a name can be used as a v1 `@input_seat` role.
pub fn valid_input_role(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub use crate::runtime::VirtualViewportSummary;
pub(crate) use reconcile::{MountChanges, MountWorkspace, SourceMount};
#[cfg(feature = "source")]
pub use reconcile::{mount_blueprint, mount_blueprint_with_tags};
pub use row_pool::{
    GuardedRowAction, GuardedVirtualDrop, PreparedRowPoolMount, PreparedRowPoolReload,
    PreparedRowWindow, RowPoolTemplate, SlotId, SlotToken, VirtualRowPool, VirtualRowPoolError,
};
pub use row_pool::{VirtualFieldSource, VirtualWriteScope};
pub use virtual_adapter::{
    KeyedVecAdapter, VirtualAdapterError, VirtualAdapterSnapshot, VirtualAdapters, VirtualKeyLease,
    VirtualRowLease, VirtualRowSize,
};

pub(crate) use virtual_adapter::extent_index::{DEFAULT_MEASURED_CAPACITY, MeasuredExtentIndex};
pub(crate) use virtual_adapter::window::{
    AdmissionScratch, AdmittedWindow, VirtualAdmission, WindowBudget,
};
pub use virtual_adapter::window::{
    VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualCell, VirtualItemKey, VirtualKeyOracle,
    VirtualReadingAnchor, VirtualRegion, VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
};

use std::{collections::BTreeMap, sync::Arc};

use fret_core::{NodeId, NodeKind, OccupantId};
use fret_core::{layout::Overflow, semantics::SemanticsNode};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::blueprint::{SourceSpan as Span, UiBlueprint};
use crate::macros::data_records;
use crate::sandbox::{Sandbox, SandboxTags};
use crate::schema::{
    ControlMetadata, ControlPortSpec, PartSpec, ProjectionSpec, PropSpec, PropType,
};
use crate::value::{PathId, ValueKind};
use crate::{DataStore, PathOrigin, SurfaceEnvironment};

pub(crate) mod rich_text;
mod submit;
pub use submit::{SubmitGrant, SubmitReceipt, SubmitReceiptError};

/// Ordered phases of frame publication across the affected mounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationStage {
    /// Stages and validates a batch of authored outputs.
    PhaseAStaging,
    /// Commits the staged changes atomically.
    PhaseBAtomicPublish,
    /// Routes host effects after the batch has been published.
    PostPublishHostEffects,
}

/// Serial issued by the data publisher for one publication batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublishBatchId(pub u64);

impl DataStore {
    /// Stages surface metrics, all supplied mounts, and optionally pending input in one publication.
    pub fn publish_surface_frame<'mount>(
        &mut self,
        tree: &mut fret_core::UiTree,
        mounts: impl IntoIterator<Item = &'mount mut MountedBundle>,
        metrics: Option<crate::frame::SurfaceFrameInput>,
        publish_actions: bool,
    ) -> crate::blueprint::Parsed<crate::frame::PublishedBatch> {
        self.publish_mount_group(tree, mounts, metrics, publish_actions)
    }
}

pub use fret_core::WriterAuthority;

impl DataStore {
    /// Resolves a live binding's write path. A host may arbitrate edits to a row list
    /// explicitly even when the list is stored locally. The selected path preserves
    /// the binding's projection, including any vector channel.
    pub fn writer_authority(&self, path: PathId) -> WriterAuthority {
        use WriterAuthority::*;
        if !self.is_writable(path) {
            return ReadOnly;
        }
        let origin = self.origin(path);
        if let Some(host) = self.projected_host_source(path) {
            return ProjectedHostPath { local: path, host };
        }
        match origin {
            Some(PathOrigin::Local) => MountedLocalPath(path),
            Some(PathOrigin::Host) => HostPath(path),
            _ => ReadOnly,
        }
    }
}

impl EventRoute {
    /// Dispatches an edit with its live occupant and the skin's declared payload.
    pub fn dispatch_proposal(
        self,
        tree: &mut fret_core::UiTree,
        owner: NodeId,
        origin: NodeId,
        kind: &fret_core::EventKind,
        input: fret_core::input::AuthoredEventInput,
        proposal: fret_core::CoreEditProposal,
    ) -> bool {
        match self {
            Self::Authored(generation) => {
                tree.queue_scoped_authored_edit(owner, origin, kind, generation, input, proposal)
            }
        }
    }
}

/// Pins a submission to the issuing editor, draft, and destination path revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorSubmitProvenance {
    pub(crate) editor: OccupantId,
    pub(crate) draft_revision: u64,
    pub(crate) path_revision: u64,
}

impl EditorSubmitProvenance {
    /// Identifies the editor occupant and both revisions at submission.
    pub const fn new(editor: OccupantId, draft_revision: u64, path_revision: u64) -> Self {
        Self {
            editor,
            draft_revision,
            path_revision,
        }
    }

    crate::macros::accessors! {
        /// Live identity of the editor that produced the submit.
        pub [const] fn editor(&self) -> OccupantId = self.editor;
        /// Revision of the draft captured when issuing the receipt.
        pub [const] fn draft_revision(&self) -> u64 = self.draft_revision;
        /// Source path revision captured when issuing the receipt.
        pub [const] fn path_revision(&self) -> u64 = self.path_revision;
    }

    crate::macros::refinements! {
        [const] fn with_path_revision(path_revision: u64);
    }
}

/// Independently sized container axes proved during admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAxisProof {
    /// Proof that the inline axis is locally independent.
    Inline,
    /// Proof that the block axis is locally independent.
    Block,
    /// Proof that both axes are locally independent.
    BothIndependent,
}

/// Inherited lexical context for independently mounted virtual rows.
#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeStack {
    pub(crate) names: SmallVec<[SmolStr; 4]>,
    pub(crate) style: crate::runtime::mount::RootStyle,
}
impl ThemeStack {
    /// Inherited theme names, from outermost to innermost.
    pub fn as_slice(&self) -> &[SmolStr] {
        &self.names
    }
}

/// The host names and record layouts used when mounting a verified `.fretb` image.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundleHostBindings {
    /// Host data keys matched against the verified extern table.
    pub externs: Vec<SmolStr>,
    /// Host action names matched against the verified action table.
    pub actions: Vec<SmolStr>,
    /// Token schema names matched against the token table.
    pub token_schemas: Vec<SmolStr>,
    /// Host record field names in ABI ordinal order, keyed by bundle-local type ID.
    pub record_fields: BTreeMap<u16, Vec<String>>,
    /// Expected HostSchemaHash from the host's bindings, if pinned.
    pub host_schema_hash: Option<[u8; 16]>,
}

impl BundleHostBindings {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

/// Resolves an authored row-template reference at a controller site to a ROM entry.
#[derive(Debug, Clone)]
pub struct BundleRowTemplate {
    pub(crate) site: (u16, u32),
    pub(crate) reference: SmolStr,
    pub(crate) entry: SmolStr,
}

impl BundleRowTemplate {
    /// Maps a row template at a controller site to its compiled entry.
    pub const fn new(site: (u16, u32), reference: SmolStr, entry: SmolStr) -> Self {
        Self {
            site,
            reference,
            entry,
        }
    }

    crate::macros::accessors! {
        /// Template owner ID and preorder node record index in the verified image.
        pub [const] fn site(&self) -> (u16, u32) = self.site;
        /// Row-template name as supplied to the controller.
        pub [const] fn reference(&self) -> &SmolStr = &self.reference;
        /// Canonical entry name in the bundle's TemplateRom.
        pub [const] fn entry(&self) -> &SmolStr = &self.entry;
    }

    crate::macros::refinements! {
        [const] fn with_site(site: (u16, u32));
        fn with_entry(entry: SmolStr);
    }
}

/// Host configuration for adapting a verified App to retained mounts and row pools.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CompiledBundleOptions {
    /// Host names and schema pin retained by every mount of this module.
    pub bindings: BundleHostBindings,
    /// Authored row-template references with an explicit ROM entry at each site.
    pub row_templates: Vec<BundleRowTemplate>,
    /// Canonical entries dedicated to row pools and excluded from public entry lists.
    pub internal_row_entries: Vec<SmolStr>,
    /// Resource and capability policy for retained mounts of the image.
    pub profile: crate::MountProfile,
    /// Required namespace when the profile is sandboxed.
    pub namespace: Option<crate::MountId>,
}

impl CompiledBundleOptions {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
}

fn serialize_optional_reload_span<S: serde::Serializer>(
    span: &Option<Span>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(transparent)]
    struct Wire(#[serde(serialize_with = "crate::blueprint::SourceSpanWire::serialize")] Span);

    span.map(Wire).serialize(serializer)
}

data_records! {
    /// Validated, store-independent declarations and expressions shared by mounted trees.
    [Clone, Default] pub struct CompiledModule {
        source: Arc<UiBlueprint>,
        sandbox: Option<Sandbox>,
        custom_tags: Vec<CustomTagSpec>,
        type_tables: Arc<crate::lowering::types::TypeGraph>,
        bundle: Option<crate::runtime::FretBundle>,
        bundle_entries: std::collections::BTreeMap<SmolStr, Span>,
        bundle_bindings: Option<BundleHostBindings>,
        bundle_row_templates: FxHashMap<(u16, u32), BTreeMap<SmolStr, SmolStr>>,
        internal_row_entries: FxHashSet<SmolStr>,
        bundle_icons: Arc<[([u8; 16], fret_render::Icon)]>,
    }
}

data_records! {
    /// Why reconciliation resets retained state or an active interaction.
    #[derive(Serialize)]
    #[serde(rename_all = "snake_case")]
    [Clone, Copy, PartialEq, Eq] pub enum ReloadResetReason {
        /// The retained node moved into a different container.
        ContainerShift,
        /// The owning component boundary changed.
        OwnerBoundaryReset,
        /// An event, write, or focus route changed.
        RouteChanged,
        /// A recycled row now serves a different item.
        OccupantChanged,
    }
    /// Reconciliation outcome for a node or a node-owned resource.
    #[derive(Serialize)]
    #[serde(rename_all = "snake_case")]
    [Clone, Copy, PartialEq, Eq] pub enum ReloadDecision {
        /// Keep the existing retained resource or session.
        Preserve,
        /// Replace the session because its continuity contract changed.
        Reset(ReloadResetReason),
        /// Retire the resource because its node no longer survives.
        Remove,
    }
    /// Reconciliation receipt for a node in the previous mount.
    [Clone, PartialEq, Eq, Serialize] pub struct ReloadSurvivor {
        pub(crate) previous: NodeId,
        pub(crate) current: Option<NodeId>,
        #[serde(serialize_with = "crate::blueprint::SourceSpanWire::serialize")]
        pub(crate) site: Span,
        #[serde(serialize_with = "serialize_optional_reload_span")]
        pub(crate) current_site: Option<Span>,
        pub(crate) evidence: ReloadEvidence,
        pub(crate) decision: ReloadDecision,
        pub(crate) resources: ReloadResources,
    }
    /// Authored identity and position considered during reconciliation.
    [Clone, PartialEq, Eq, Serialize] pub struct ReloadEvidence {
        pub(crate) key: Option<SmolStr>,
        pub(crate) handle: Option<SmolStr>,
        pub(crate) instance: Option<InstanceId>,
        pub(crate) ordinal: Option<usize>,
    }
    /// Reconciliation decisions for resources previously owned by a node.
    [Clone, Copy, PartialEq, Eq, Serialize] pub struct ReloadResources {
        pub(crate) retained_state: ReloadDecision,
        pub(crate) editor: ReloadDecision,
        pub(crate) ime: ReloadDecision,
        pub(crate) focus: ReloadDecision,
        pub(crate) capture: ReloadDecision,
        pub(crate) host_children: ReloadDecision,
        pub(crate) presence: ReloadDecision,
        pub(crate) event_route: ReloadDecision,
    }
    /// Retained-node impact of a successful blueprint reload.
    #[non_exhaustive]
    [Default, Clone, PartialEq, Eq, Serialize] pub struct PatchImpactReport {
        /// Decisions for nodes considered during reconciliation.
        pub survivors: Vec<ReloadSurvivor>,
        /// Nodes entering the mount after reconciliation.
        pub entering: Vec<NodeId>,
    }
}

impl ReloadEvidence {
    /// Records the authored and positional evidence for a reload match.
    pub const fn new(
        key: Option<SmolStr>,
        handle: Option<SmolStr>,
        instance: Option<InstanceId>,
        ordinal: Option<usize>,
    ) -> Self {
        Self {
            key,
            handle,
            instance,
            ordinal,
        }
    }

    crate::macros::accessors! {
        /// Authored reconciliation key, when available.
        pub [const] fn key(&self) -> Option<&SmolStr> = self.key.as_ref();
        /// Authored handle, when available.
        pub [const] fn handle(&self) -> Option<&SmolStr> = self.handle.as_ref();
        /// Owning template instance, when known.
        pub [const] fn instance(&self) -> Option<InstanceId> = self.instance;
        /// Original sibling position used by unkeyed reconciliation.
        pub [const] fn ordinal(&self) -> Option<usize> = self.ordinal;
    }

    crate::macros::refinements! {
        fn with_key(key: Option<SmolStr>);
        fn with_handle(handle: Option<SmolStr>);
        [const] fn with_instance(instance: Option<InstanceId>);
        [const] fn with_ordinal(ordinal: Option<usize>);
    }

    /// Returns the matching key, handle, instance and sibling ordinal.
    pub fn into_parts(
        self,
    ) -> (
        Option<SmolStr>,
        Option<SmolStr>,
        Option<InstanceId>,
        Option<usize>,
    ) {
        let Self {
            key,
            handle,
            instance,
            ordinal,
        } = self;
        (key, handle, instance, ordinal)
    }
}

impl ReloadResources {
    /// Applies one decision to every resource before individual overrides.
    pub const fn new(decision: ReloadDecision) -> Self {
        Self {
            retained_state: decision,
            editor: decision,
            ime: decision,
            focus: decision,
            capture: decision,
            host_children: decision,
            presence: decision,
            event_route: decision,
        }
    }

    crate::macros::accessors! {
        /// Whether the node retains its state.
        pub [const] fn retained_state(&self) -> ReloadDecision = self.retained_state;
        /// Whether an editor session continues.
        pub [const] fn editor(&self) -> ReloadDecision = self.editor;
        /// Whether active IME composition continues.
        pub [const] fn ime(&self) -> ReloadDecision = self.ime;
        /// Whether focus is retained.
        pub [const] fn focus(&self) -> ReloadDecision = self.focus;
        /// Whether pointer capture continues.
        pub [const] fn capture(&self) -> ReloadDecision = self.capture;
        /// Whether host-owned children remain attached.
        pub [const] fn host_children(&self) -> ReloadDecision = self.host_children;
        /// Whether a presence transition continues.
        pub [const] fn presence(&self) -> ReloadDecision = self.presence;
        /// Whether the authored event route remains valid.
        pub [const] fn event_route(&self) -> ReloadDecision = self.event_route;
    }

    crate::macros::refinements! {
        [const] fn with_retained_state(retained_state: ReloadDecision);
        [const] fn with_editor(editor: ReloadDecision);
        [const] fn with_ime(ime: ReloadDecision);
        [const] fn with_focus(focus: ReloadDecision);
        [const] fn with_capture(capture: ReloadDecision);
        [const] fn with_host_children(host_children: ReloadDecision);
        [const] fn with_presence(presence: ReloadDecision);
        [const] fn with_event_route(event_route: ReloadDecision);
    }

    /// Returns decisions for retained state, editor, IME, focus, capture,
    /// host children, presence and the event route.
    pub fn into_parts(
        self,
    ) -> (
        ReloadDecision,
        ReloadDecision,
        ReloadDecision,
        ReloadDecision,
        ReloadDecision,
        ReloadDecision,
        ReloadDecision,
        ReloadDecision,
    ) {
        let Self {
            retained_state,
            editor,
            ime,
            focus,
            capture,
            host_children,
            presence,
            event_route,
        } = self;
        (
            retained_state,
            editor,
            ime,
            focus,
            capture,
            host_children,
            presence,
            event_route,
        )
    }
}

impl ReloadSurvivor {
    /// Records the identity, source sites and resource decisions for a previous node.
    pub const fn new(
        previous: NodeId,
        current: Option<NodeId>,
        site: Span,
        current_site: Option<Span>,
        evidence: ReloadEvidence,
        decision: ReloadDecision,
        resources: ReloadResources,
    ) -> Self {
        Self {
            previous,
            current,
            site,
            current_site,
            evidence,
            decision,
            resources,
        }
    }

    crate::macros::accessors! {
        /// Node before reconciliation.
        pub [const] fn previous(&self) -> NodeId = self.previous;
        /// Matching node after reconciliation, when one survives.
        pub [const] fn current(&self) -> Option<NodeId> = self.current;
        /// Source location of the previous node.
        pub [const] fn site(&self) -> Span = self.site;
        /// Source location of the matching replacement.
        pub [const] fn current_site(&self) -> Option<Span> = self.current_site;
        /// Authored and structural evidence used to match the nodes.
        pub [const] fn evidence(&self) -> &ReloadEvidence = &self.evidence;
        /// Reconciliation decision for the node's retained identity.
        pub [const] fn decision(&self) -> ReloadDecision = self.decision;
        /// Individual lifecycle decisions for the node's resources.
        pub [const] fn resources(&self) -> ReloadResources = self.resources;
    }

    crate::macros::refinements! {
        [const] fn with_resources(resources: ReloadResources);
        fn with_evidence(evidence: ReloadEvidence);
        [const] fn with_decision(decision: ReloadDecision);
    }

    /// Returns both identities, both source sites, evidence, the node decision and resource decisions.
    pub fn into_parts(
        self,
    ) -> (
        NodeId,
        Option<NodeId>,
        Span,
        Option<Span>,
        ReloadEvidence,
        ReloadDecision,
        ReloadResources,
    ) {
        let Self {
            previous,
            current,
            site,
            current_site,
            evidence,
            decision,
            resources,
        } = self;
        (
            previous,
            current,
            site,
            current_site,
            evidence,
            decision,
            resources,
        )
    }
}

data_records! {
    /// Source-level properties and widget parts for an authored tag.
    #[non_exhaustive]
    [Clone, Copy] pub struct TagSpec {
        /// Registered tag spelling.
        pub tag: &'static str,
        /// Properties supplied by the host extension.
        pub props: &'static [CustomPropSpec],
        /// Capability required by a sandboxed mount to use the tag.
        pub sandbox_tag: SandboxTags,
        properties: &'static [PropSpec], parts: Option<&'static [PartSpec]>,
        ports: &'static [ControlPortSpec], projections: &'static [ProjectionSpec],
        wire_id:u8,
        control_metadata: ControlMetadata,
        default_kind: Option<fn() -> NodeKind>, default_focusable: Option<bool>,
        default_semantics: Option<fn() -> SemanticsNode>, default_overflow: Option<[Overflow; 2]>,
        checked_scope: bool, authoring: Option<fn() -> crate::schema::TagDescriptor>,
        pub(crate) package: Option<&'static str>, contract: Option<u32>,
        commit_policies: &'static [(&'static str, &'static [crate::schema::CommitPolicy])],
        value_events: &'static [(&'static str, &'static str)],
        record_types: Option<fn() -> Vec<crate::schema::TypeDescriptor>>,
        pub(crate) root_part: Option<(crate::schema::PartRole, &'static [&'static str])>,
        pub(crate) property_coercions: &'static [crate::schema::PropertyCoercionSpec],
        pub(crate) scalar_coercions: &'static [crate::schema::PropertyCoercionSpec],
        pub(crate) port_domains: &'static [crate::schema::PortDomainSpec],
        pub(crate) template_ref_props: &'static [&'static str],
        pub(crate) virtual_source_policy: crate::schema::VirtualSourcePolicy,
        pub(crate) reset_contract: Option<crate::schema::ResetSpec>,
        pub(crate) adapters: Option<fn() -> Vec<crate::schema::AdapterDescriptor>>,
    }
    /// Required properties are validated on the element. Reactive consumers still check the runtime kind.
    [Clone, Copy, PartialEq, Eq] pub struct CustomPropSpec {
        pub(crate) name: &'static str,
        pub(crate) kind: ValueKind,
        pub(crate) required: bool,
    }
    /// Coalesced changes since the last delta drain, in node ID order.
    #[non_exhaustive]
    [Default, PartialEq, Eq] pub struct MountDelta {
        /// Nodes entering the mounted tree.
        pub spawned: Vec<NodeId>,
        /// Surviving nodes whose active properties changed.
        pub props_changed: Vec<NodeId>,
        /// Nodes removed from the mounted tree.
        pub removed: Vec<NodeId>,
        /// Reused nodes whose controller-owned interaction should be cancelled.
        pub sessions_reset: Vec<NodeId>,
        /// Reused nodes whose authored part name, tag, or active membership changed.
        pub parts_changed: Vec<NodeId>,
        /// Parents whose authored children changed order.
        pub reordered: Vec<NodeId>,
        /// Surviving parents whose authored child membership changed.
        pub dirty_parents: Vec<NodeId>,
    }
    /// A Rust child attached directly to a blueprint container without a host slot.
    [Clone, Copy, PartialEq, Eq] pub struct MountOwnership {
        parent: NodeId,
        child: NodeId
    }
    /// Configures instance-local state without mutating the compiled module.
    #[non_exhaustive]
    [Default] pub struct MountOptions {
        /// An optional local namespace. A unique namespace is generated by default.
        pub namespace: Option<crate::MountId>,
        /// Records deltas for controllers that regularly call [`MountedBundle::take_delta`].
        /// Defaults to `false`. Effective properties and tree updates are available with either setting.
        pub track_changes: bool,
        /// Allows a partial preview to mount an entry without its required arguments.
        pub allow_incomplete_parameters: bool,
        /// Environment scope used to resolve responsive and preference values.
        pub environment: EnvironmentScope,
        /// Seat used by unqualified input reads during presentation.
        pub presentation_seat: fret_core::SeatId,
        /// Named seat roles supplied by the host for this mount.
        pub input_roles: Vec<(SmolStr, fret_core::SeatId)>,
        /// Host-injected initial snapshots for active `@virtual` adapters.
        pub virtual_adapters: Option<VirtualAdapters>,
    }
}

impl CustomPropSpec {
    /// Declares a host property and its required value kind.
    pub const fn new(name: &'static str, kind: ValueKind, required: bool) -> Self {
        Self {
            name,
            kind,
            required,
        }
    }

    crate::macros::accessors! {
        /// Author-facing property name.
        pub [const] fn name(&self) -> &'static str = self.name;
        /// Runtime value kind accepted by the property.
        pub [const] fn kind(&self) -> ValueKind = self.kind;
        /// Whether a declaration must supply the property.
        pub [const] fn required(&self) -> bool = self.required;
    }

    crate::macros::refinements! {
        [const] fn with_required(required: bool);
    }
}

impl MountOwnership {
    /// Identifies a host child and the blueprint parent that owns its attachment point.
    pub const fn new(parent: NodeId, child: NodeId) -> Self {
        Self { parent, child }
    }

    crate::macros::accessors! {
        /// Node that owns the attachment point.
        pub [const] fn parent(&self) -> NodeId = self.parent;
        /// Host-owned child attached outside the declared blueprint structure.
        pub [const] fn child(&self) -> NodeId = self.child;
    }

    crate::macros::refinements! {
        [const] fn with_child(child: NodeId);
    }

    /// Returns the attachment parent and its host-owned child.
    pub fn into_parts(self) -> (NodeId, NodeId) {
        let Self { parent, child } = self;
        (parent, child)
    }
}

/// Mount configuration with host material bindings.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct MountAdmissionOptions {
    /// Configuration used by the retained mount.
    pub mount: MountOptions,
    /// Host material bindings for the compiled App.
    pub materials: Vec<crate::runtime::BundleMaterialBinding>,
}

impl MountOptions {
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Supplies the host's reflected `@material` bindings for this mount.
    pub fn with_materials(
        self,
        materials: Vec<crate::runtime::BundleMaterialBinding>,
    ) -> MountAdmissionOptions {
        MountAdmissionOptions {
            mount: self,
            materials,
            ..Default::default()
        }
    }
}

impl MountAdmissionOptions {
    /// Mounts a compiled module with this host admission configuration.
    pub fn mount(
        self,
        program: &Arc<CompiledModule>,
        tree: &mut fret_core::UiTree,
        store: &mut DataStore,
        template: &str,
    ) -> crate::blueprint::Parsed<MountedBundle> {
        program.mount_with_admission(tree, store, template, self)
    }
}

impl MountDelta {
    /// Updates selected fields and returns the resulting record.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    pub(crate) fn clear(&mut self) {
        self.spawned.clear();
        self.props_changed.clear();
        self.removed.clear();
        self.sessions_reset.clear();
        self.parts_changed.clear();
        self.reordered.clear();
        self.dirty_parents.clear();
    }
}

/// Chooses the presenting root whose environment the mount reads.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum EnvironmentScope {
    #[default]
    /// Samples the environment of the presenting surface.
    Surface,
    /// Publishes this environment before initializing the mount's state and bindings.
    Initial(SurfaceEnvironment),
    /// Reads the already published environment of an existing presenting root in this tree.
    Shared(NodeId),
}

/// A tag registered by a host or widget kit.
pub type CustomTagSpec = TagSpec;

impl TagSpec {
    /// Assign the canonical built-in controller number. Roles follow descriptor order.
    pub const fn with_wire_id(mut self, id: u8) -> Self {
        self.wire_id = id;
        self
    }
    /// Canonical controller number, or zero for non-controller tags.
    pub const fn wire_id(&self) -> u8 {
        self.wire_id
    }
    /// Resolve a verified endpoint only within its declaring protocol.
    pub fn wire_role(&self, wire: fret_loader::WireAttachment) -> Option<&'static str> {
        if wire.controller_id() != self.wire_id {
            return None;
        }
        Some(
            self.parts()
                .get(usize::from(wire.sub_role_id().checked_sub(1)?))?
                .name(),
        )
    }

    /// Reports whether the environment scopes can share retained state during reload.
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        fn same_factory<Output>(
            left: Option<fn() -> Output>,
            right: Option<fn() -> Output>,
        ) -> bool {
            match (left, right) {
                (None, None) => true,
                (Some(left), Some(right)) => std::ptr::fn_addr_eq(left, right),
                _ => false,
            }
        }
        self.tag == other.tag
            && self.wire_id == other.wire_id
            && self.props == other.props
            && self.sandbox_tag == other.sandbox_tag
            && self.properties == other.properties
            && self.parts == other.parts
            && self.ports == other.ports
            && self.projections == other.projections
            && self.control_metadata == other.control_metadata
            && same_factory(self.default_kind, other.default_kind)
            && same_factory(self.default_semantics, other.default_semantics)
            && self.default_focusable == other.default_focusable
            && self.default_overflow == other.default_overflow
            && self.checked_scope == other.checked_scope
            && self.package == other.package
            && self.contract == other.contract
            && self.commit_policies == other.commit_policies
            && self.value_events == other.value_events
            && same_factory(self.record_types, other.record_types)
            && same_factory(self.authoring, other.authoring)
            && self.root_part == other.root_part
            && self.property_coercions == other.property_coercions
            && self.scalar_coercions == other.scalar_coercions
            && self.port_domains == other.port_domains
            && self.template_ref_props == other.template_ref_props
            && self.virtual_source_policy == other.virtual_source_policy
            && self.reset_contract == other.reset_contract
            && same_factory(self.adapters, other.adapters)
    }
    /// Creates a tag with the supplied name and extension properties.
    pub const fn new(tag: &'static str, props: &'static [CustomPropSpec]) -> Self {
        Self {
            tag,
            props,
            sandbox_tag: SandboxTags::BOX,
            properties: &[],
            parts: None,
            ports: &[],
            projections: &[],
            wire_id: 0,
            control_metadata: ControlMetadata::EMPTY,
            default_kind: None,
            default_focusable: None,
            default_semantics: None,
            default_overflow: None,
            checked_scope: false,
            authoring: None,
            package: None,
            contract: None,
            commit_policies: &[],
            value_events: &[],
            record_types: None,
            root_part: None,
            property_coercions: &[],
            scalar_coercions: &[],
            port_domains: &[],
            template_ref_props: &[],
            virtual_source_policy: crate::schema::VirtualSourcePolicy::Adapter,
            reset_contract: None,
            adapters: None,
        }
    }

    /// Supplies the same data-only contract distributed to authoring tools.
    pub const fn with_authoring_descriptor(
        mut self,
        descriptor: fn() -> crate::schema::TagDescriptor,
    ) -> Self {
        self.authoring = Some(descriptor);
        self
    }

    /// Looks up the authoring descriptor for a previously validated registration.
    pub fn authoring_descriptor(&self) -> Option<crate::schema::TagDescriptor> {
        self.try_authoring_descriptor().ok().flatten()
    }

    /// Returns the authoring descriptor, or an error if projection cannot represent the registration.
    pub fn try_authoring_descriptor(
        &self,
    ) -> Result<Option<crate::schema::TagDescriptor>, crate::schema::DescriptorError> {
        if let Some(describe) = self.authoring {
            return Ok(Some(describe()));
        }
        let (Some(package), Some(contract)) = (self.package, self.contract) else {
            return Ok(None);
        };
        self.try_descriptor(package, contract, &format!("{package}.{}", self.tag))
            .map(Some)
    }

    /// Pins the package and revision of an externally registered controller contract.
    pub const fn with_projected_contract(mut self, package: &'static str, contract: u32) -> Self {
        self.package = Some(package);
        self.contract = Some(contract);
        self
    }

    #[cfg(feature = "source")]
    pub(super) fn qualify(mut self, package: &'static str) -> Self {
        self.package = Some(package);
        self
    }

    pub(crate) fn matches_name(&self, name: &str) -> bool {
        name.split_once("::")
            .map_or(self.tag == name, |(package, key)| {
                self.package == Some(package) && self.tag == key
            })
    }

    pub(super) fn same_id(&self, other: &Self) -> bool {
        self.tag == other.tag && self.package == other.package
    }

    /// Sets the allowed commit policies for the controller's ports.
    pub const fn with_port_commit_policies(
        mut self,
        policies: &'static [(&'static str, &'static [crate::schema::CommitPolicy])],
    ) -> Self {
        self.commit_policies = policies;
        self
    }

    pub(crate) fn port_commit_policies(
        &self,
        name: &str,
    ) -> Option<&'static [crate::schema::CommitPolicy]> {
        self.commit_policies
            .iter()
            .find_map(|(port, policies)| (*port == name).then_some(*policies))
    }

    /// Registers events emitted by value changes.
    pub const fn with_value_events(
        mut self,
        events: &'static [(&'static str, &'static str)],
    ) -> Self {
        self.value_events = events;
        self
    }

    pub(crate) fn event_payload_kind(&self, name: &str) -> Option<&'static str> {
        self.value_events
            .iter()
            .find_map(|(event, kind)| (*event == name).then_some(*kind))
    }

    pub(crate) fn value_events(&self) -> &'static [(&'static str, &'static str)] {
        self.value_events
    }

    /// Supplies named record types used by this tag's authoring contract.
    pub const fn with_record_types(
        mut self,
        types: fn() -> Vec<crate::schema::TypeDescriptor>,
    ) -> Self {
        self.record_types = Some(types);
        self
    }

    pub(crate) fn record_types(&self) -> Vec<crate::schema::TypeDescriptor> {
        self.record_types.map_or_else(Vec::new, |types| types())
    }

    /// Declares the retained root as an attachment endpoint, independently of named parts.
    pub const fn with_root_part(
        mut self,
        role: crate::schema::PartRole,
        routes: &'static [&'static str],
    ) -> Self {
        self.root_part = Some((role, routes));
        self
    }

    /// Registers author-to-runtime property coercions.
    pub const fn with_property_coercions(
        mut self,
        coercions: &'static [crate::schema::PropertyCoercionSpec],
    ) -> Self {
        self.property_coercions = coercions;
        self
    }

    /// Registers same-name scalar coercions (e.g. `Length::Px` or `Number` for distances).
    pub const fn with_scalar_coercions(
        mut self,
        coercions: &'static [crate::schema::PropertyCoercionSpec],
    ) -> Self {
        self.scalar_coercions = coercions;
        self
    }

    pub(crate) fn property_coercion(
        &self,
        name: &str,
    ) -> Option<crate::schema::PropertyCoercionSpec> {
        self.property_coercions
            .iter()
            .find(|spec| spec.property() == name)
            .copied()
    }

    pub(crate) fn authored_property_kind(&self, name: &str) -> Option<PropType> {
        self.property_coercion(name)
            .map(|spec| spec.conversion().source_kind())
            .or_else(|| self.property(name).map(|prop| prop.kind()))
    }

    /// Configures accepted kinds and constraints for writable ports.
    pub const fn with_port_domains(
        mut self,
        domains: &'static [crate::schema::PortDomainSpec],
    ) -> Self {
        self.port_domains = domains;
        self
    }

    pub(crate) fn port_domain(&self, name: &str) -> Option<crate::schema::PortDomainSpec> {
        self.port_domains
            .iter()
            .find(|domain| domain.port() == name)
            .copied()
    }

    /// Registers properties that refer to checked template declarations.
    pub const fn with_template_ref_props(mut self, properties: &'static [&'static str]) -> Self {
        self.template_ref_props = properties;
        self
    }

    /// Sets the controller's admitted virtual source policy.
    pub const fn with_virtual_source_policy(
        mut self,
        policy: crate::schema::VirtualSourcePolicy,
    ) -> Self {
        self.virtual_source_policy = policy;
        self
    }

    /// Registers the transient state reset used when an occupant is recycled.
    pub const fn with_reset_contract(mut self, reset: crate::schema::ResetSpec) -> Self {
        self.reset_contract = Some(reset);
        self
    }

    /// Registers windowed data interfaces accepted by the controller.
    pub const fn with_adapters(
        mut self,
        adapters: fn() -> Vec<crate::schema::AdapterDescriptor>,
    ) -> Self {
        self.adapters = Some(adapters);
        self
    }

    /// Describes properties consumed by the tag in addition to general properties.
    pub const fn with_properties(mut self, properties: &'static [PropSpec]) -> Self {
        self.properties = properties;
        self
    }

    /// Describes the controller's parts and establishes an ownership boundary.
    pub const fn with_parts(mut self, parts: &'static [PartSpec]) -> Self {
        self.parts = Some(parts);
        self
    }

    /// Supplies the controller's authoring metadata and capabilities.
    pub const fn with_control_metadata(
        mut self,
        ports: &'static [ControlPortSpec],
        projections: &'static [ProjectionSpec],
    ) -> Self {
        self.ports = ports;
        self.projections = projections;
        self
    }

    /// Returns the declared controller ports.
    pub const fn ports(&self) -> &'static [ControlPortSpec] {
        self.ports
    }

    /// Returns the property driving presence for the declared control, if any.
    pub fn presence_property(&self) -> Option<&'static str> {
        self.ports
            .iter()
            .find(|port| port.phase() == crate::schema::PortPhase::Presence)
            .map(|port| port.name())
    }

    /// Returns the control's declared visual and semantic projections.
    pub const fn projections(&self) -> &'static [ProjectionSpec] {
        self.projections
    }

    /// Declares the behavior associated with the root and the parts in [`Self::with_parts`].
    pub const fn with_control_behavior(mut self, metadata: ControlMetadata) -> Self {
        self.control_metadata = metadata;
        self
    }

    /// Returns the control's authoring metadata.
    pub const fn control_metadata(&self) -> ControlMetadata {
        self.control_metadata
    }

    /// Includes the exact kinds and required flags of registered extension properties.
    pub fn properties(&self) -> impl Iterator<Item = PropSpec> + '_ {
        self.props
            .iter()
            .map(|prop| {
                PropSpec::new(prop.name, PropType::Value(prop.kind)).with_required(prop.required)
            })
            .chain(self.properties.iter().copied())
            .map(|prop| prop.with_name(canonical_property(self.tag, prop.name())))
    }

    /// Finds a tag-specific property by its authored or canonical name.
    pub fn property(&self, name: &str) -> Option<PropSpec> {
        let name = canonical_property(self.tag, name);
        self.properties().find(|prop| prop.name() == name)
    }

    /// A widget owns the parts below it, up to a nested widget's root.
    pub const fn is_part_boundary(&self) -> bool {
        self.parts.is_some()
    }

    /// Returns the declared parts for attachment validation.
    pub const fn parts(&self) -> &'static [PartSpec] {
        match self.parts {
            Some(parts) => parts,
            None => &[],
        }
    }

    /// Sets the starting kind before applying authored properties. Use a pure factory: it can
    /// be called again when authoring properties or pseudo-state styles change.
    pub const fn with_default_kind(mut self, make: fn() -> NodeKind) -> Self {
        self.default_kind = Some(make);
        self
    }

    /// Supplies the focusability when no `focusable` declaration applies.
    pub const fn with_default_focusable(mut self, focusable: bool) -> Self {
        self.default_focusable = Some(focusable);
        self
    }

    /// Supplies default overflow modes before applying authored scrolling properties.
    pub const fn with_default_overflow(mut self, horizontal: Overflow, vertical: Overflow) -> Self {
        self.default_overflow = Some([horizontal, vertical]);
        self
    }

    /// Exposes the effective `checked` declaration to descendants as `$self.checked`.
    pub const fn with_checked_scope(mut self) -> Self {
        self.checked_scope = true;
        self
    }

    /// Requires all of these sandbox capabilities to instantiate this tag.
    pub const fn with_sandbox_tag(mut self, sandbox_tag: SandboxTags) -> Self {
        self.sandbox_tag = sandbox_tag;
        self
    }

    /// Seeds semantics at mount or retag. Authored semantic fields override these defaults and
    /// use the pure factory again when their declarations no longer supply a value.
    pub const fn with_default_semantics(mut self, make: fn() -> SemanticsNode) -> Self {
        self.default_semantics = Some(make);
        self
    }

    pub(crate) fn bundle_defaults(
        &self,
        kind: &mut NodeKind,
        style: &mut fret_core::NodeStyle,
    ) -> Option<SemanticsNode> {
        if let Some(make) = self.default_kind {
            *kind = make();
        }
        if let Some(focusable) = self.default_focusable {
            style.focus_mode = focusable.into();
        }
        if let Some([x, y]) = self.default_overflow {
            style.overflow_x = x;
            style.overflow_y = y;
        }
        self.default_semantics.map(|make| make())
    }
}
